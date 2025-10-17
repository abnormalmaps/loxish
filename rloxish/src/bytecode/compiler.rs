use std::rc::Rc;

use crate::parser::{
    ExprArena, ExprNode, ExprNodeRef, ForStmtInitializer, Lit, StmtArena, StmtNode, StmtNodeRef,
    VarDeclRhs,
};
use crate::tokenizer::{TokenArena, TokenType};

use super::CompilerError;
use super::chunk::{Chunk, ConstObject, ConstUpvalueRef, InputOpcode};
use super::chunk_writer::ChunkWriter;

struct CompilerState<'a> {
    src: &'a [u8],
    tokens: &'a TokenArena,
    exprs: &'a ExprArena,
    stmts: &'a StmtArena,
    chunk_writer: ChunkWriter,
    curr_scope_depth: usize,
    in_class: bool,
    in_initializer: bool,
    // TODO: Would probably be better as hashmap
    locals: Vec<Local>,
    upvalues: Vec<Upvalue>,
    function_nonlocal_scopes: Vec<(Vec<Local>, Vec<Upvalue>)>,
}

#[derive(Debug)]
struct Local {
    name: Rc<str>,
    scope: usize,
    captured: bool,
}

#[derive(Debug)]
enum Resolution {
    Local(usize),
    Upvalue(usize),
    Global,
}

#[derive(Debug)]
pub(crate) struct Upvalue {
    name: Rc<str>,
    pub(crate) location: UpvalueLocation,
}

#[derive(Debug, PartialEq)]
pub enum UpvalueLocation {
    // Value is at locals[index] in the enclosing scope.
    EnclosingLocal(u32),
    // Value is at upvalues[index] in the enclosing scope.
    EnclosingUpvalue(u32),
}

impl CompilerState<'_> {
    fn write_op(&mut self, opcode: InputOpcode, line: u32) -> Result<u32, CompilerError> {
        self.chunk_writer
            .write_op(opcode, line)
            .map_err(CompilerError::ChunkWriteError)
    }

    fn patch_jump(&mut self, jump_instr_idx: u32, target: u32) -> Result<(), CompilerError> {
        self.chunk_writer
            .patch_jump(jump_instr_idx, target)
            .map_err(CompilerError::ChunkWriteError)
    }

    fn patch_jump_next(&mut self, jump_instr_idx: u32) -> Result<(), CompilerError> {
        self.patch_jump(jump_instr_idx, self.chunk_writer.get_current_local_ip())
    }

    /// Add a local to the current scope. If allow_use is on, it can be used immediately.
    fn add_local(&mut self, name: Rc<str>, allow_use: bool) -> Result<(), CompilerError> {
        if self.locals.len() >= (1 << 24) {
            return Err(CompilerError::TempErr("Too many locals in function"));
        }
        self.locals.push(Local {
            name,
            scope: if allow_use {
                self.curr_scope_depth
            } else {
                usize::MAX
            },
            captured: false,
        });
        Ok(())
    }

    fn resolve_local(&mut self, name: &str) -> Result<Resolution, CompilerError> {
        fn insert_upvalue_or_reuse(
            upvalues: &mut Vec<Upvalue>,
            name: Rc<str>,
            location: UpvalueLocation,
        ) -> Result<usize, CompilerError> {
            // TODO: Should be a hashmap instead
            for (idx, upvalue) in upvalues.iter().enumerate() {
                if name == upvalue.name {
                    assert!(location == upvalue.location);
                    return Ok(idx);
                }
            }
            insert_upvalue_for_scope(upvalues, name, location)
        }
        fn insert_upvalue_for_scope(
            upvalues: &mut Vec<Upvalue>,
            name: Rc<str>,
            location: UpvalueLocation,
        ) -> Result<usize, CompilerError> {
            let up_idx = upvalues.len();
            if up_idx > (1 << 24) {
                return Err(CompilerError::TempErr("Too many upvalues in function"));
            }
            upvalues.push(Upvalue { name, location });
            Ok(up_idx)
        }
        // Check locals first:
        for (idx, local) in self.locals.iter().enumerate().rev() {
            if name == &*local.name {
                return Ok(Resolution::Local(idx));
            }
        }
        // Check used upvalues:
        for (idx, upvalue) in self.upvalues.iter().enumerate() {
            if name == &*upvalue.name {
                return Ok(Resolution::Upvalue(idx));
            }
        }
        // Upvalue does not already exist, check if a local with the same name exists higher
        let mut scope_position = None;
        'outer: for (scope_idx, (enclosing_locals, ..)) in
            self.function_nonlocal_scopes.iter_mut().enumerate().rev()
        {
            for (local_idx, local) in enclosing_locals.iter_mut().enumerate().rev() {
                if name == &*local.name {
                    local.captured = true;
                    scope_position = Some((scope_idx, local_idx));
                    break 'outer;
                }
            }
        }

        if let Some((scope_idx, local_idx)) = scope_position {
            let name = name.into();
            if scope_idx == self.function_nonlocal_scopes.len() - 1 {
                // The enclosing scope is the one containing the upvalue, so we just reference its
                // index directly.
                insert_upvalue_for_scope(
                    &mut self.upvalues,
                    name,
                    UpvalueLocation::EnclosingLocal(local_idx.try_into().unwrap()),
                )
                .map(Resolution::Upvalue)
            } else {
                // Set the enclosing scope of the scope containing the upvalue to reference the
                // local directly:
                let mut up_idx = insert_upvalue_or_reuse(
                    &mut self.function_nonlocal_scopes[scope_idx + 1].1,
                    name.clone(),
                    UpvalueLocation::EnclosingLocal(local_idx.try_into().unwrap()),
                )?;
                for (_, upvalues) in self.function_nonlocal_scopes[(scope_idx + 2)..].iter_mut() {
                    up_idx = insert_upvalue_or_reuse(
                        upvalues,
                        name.clone(),
                        UpvalueLocation::EnclosingUpvalue(up_idx.try_into().unwrap()),
                    )?;
                }
                insert_upvalue_for_scope(
                    &mut self.upvalues,
                    name,
                    UpvalueLocation::EnclosingUpvalue(up_idx.try_into().unwrap()),
                )
                .map(Resolution::Upvalue)
            }
        } else {
            // Upvalue does not exist, return as global.
            Ok(Resolution::Global)
        }
    }

    fn declare_var(&mut self, name: Rc<str>) -> Result<(), CompilerError> {
        if self.curr_scope_depth > 0 {
            for Local {
                name: local, scope, ..
            } in self.locals.iter().rev()
            {
                if *scope < self.curr_scope_depth {
                    break;
                }
                if *local == name {
                    return Err(CompilerError::TempErr("Variable already declared in scope"));
                }
            }
            self.add_local(name, false)?;
        }
        Ok(())
    }

    fn define_var(&mut self, name: Rc<str>, line: u32) -> Result<(), CompilerError> {
        if self.curr_scope_depth > 0 {
            self.locals.last_mut().unwrap().scope = self.curr_scope_depth;
            Ok(())
        } else {
            self.write_op(InputOpcode::DefineGlobal(name.to_string()), line)?;
            Ok(())
        }
    }

    /// Declares a function so that it can be used in local scopes, without allowing it to create a
    /// global variable if in global scope (since it will be created later)
    fn declare_fun(&mut self, name: Rc<str>) -> Result<(), CompilerError> {
        if self.curr_scope_depth > 0 {
            for Local {
                name: local, scope, ..
            } in self.locals.iter().rev()
            {
                if *scope < self.curr_scope_depth {
                    break;
                }
                if *local == name {
                    return Err(CompilerError::TempErr("Variable already declared in scope"));
                }
            }
            self.add_local(name, true)?;
        }
        Ok(())
    }

    fn begin_scope(&mut self) {
        self.curr_scope_depth = self.curr_scope_depth.checked_add(1).unwrap();
    }
    fn end_scope(&mut self, line: u32, write_pops: bool) -> Result<(), CompilerError> {
        let start = self.locals.len();
        let mut end = self.locals.len();
        for Local { scope, .. } in self.locals.iter().rev() {
            if *scope < self.curr_scope_depth {
                break;
            }
            end -= 1;
        }
        if write_pops {
            let diff = start.checked_sub(end).unwrap();
            if diff != 0 {
                self.write_op(InputOpcode::CloseUpvalues(diff), line)?;
            }
        }
        self.locals.truncate(end);
        self.curr_scope_depth = self.curr_scope_depth.checked_sub(1).unwrap();
        Ok(())
    }

    fn visit_expr(&mut self, expr: ExprNodeRef) -> Result<(), CompilerError> {
        let line = self.exprs[expr].line(self.tokens, self.exprs);
        match &self.exprs[expr] {
            ExprNode::Unary { right, op_token } => {
                self.visit_expr(*right)?;
                let opcode = match self.tokens[*op_token].token_type {
                    TokenType::Bang => InputOpcode::Not,
                    TokenType::Minus => InputOpcode::Neg,
                    _ => unreachable!(),
                };
                self.write_op(opcode, line)?;
                Ok(())
            }
            ExprNode::Binary {
                left,
                right,
                op_token,
            } => {
                let tt = &self.tokens[*op_token].token_type;
                match tt {
                    TokenType::And => {
                        self.visit_expr(*left)?;
                        let jump = self.write_op(InputOpcode::JumpIfFalse, line)?;
                        self.write_op(InputOpcode::Pop, line)?;
                        self.visit_expr(*right)?;
                        return self.patch_jump_next(jump);
                    }
                    TokenType::Or => {
                        self.visit_expr(*left)?;
                        let false_jump = self.write_op(InputOpcode::JumpIfFalse, line)?;
                        let true_jump = self.write_op(InputOpcode::Jump, line)?;
                        self.patch_jump_next(false_jump)?;
                        self.write_op(InputOpcode::Pop, line)?;
                        self.visit_expr(*right)?;
                        return self.patch_jump_next(true_jump);
                    }
                    _ => {}
                }
                self.visit_expr(*left)?;
                self.visit_expr(*right)?;
                let (opcode, opcode2) = match tt {
                    TokenType::Comma => (InputOpcode::Swap, Some(InputOpcode::Pop)),
                    TokenType::Minus => (InputOpcode::Sub, None),
                    TokenType::Plus => (InputOpcode::Add, None),
                    TokenType::Slash => (InputOpcode::Div, None),
                    TokenType::Star => (InputOpcode::Mul, None),
                    TokenType::BangEqual => (InputOpcode::Eq, Some(InputOpcode::Not)),
                    TokenType::EqualEqual => (InputOpcode::Eq, None),
                    TokenType::Greater => (InputOpcode::Greater, None),
                    TokenType::GreaterEqual => (InputOpcode::GreaterEq, None),
                    TokenType::Less => (InputOpcode::GreaterEq, Some(InputOpcode::Not)),
                    TokenType::LessEqual => (InputOpcode::Greater, Some(InputOpcode::Not)),
                    _ => unreachable!(),
                };
                self.write_op(opcode, line)?;
                if let Some(opcode2) = opcode2 {
                    self.write_op(opcode2, line)?;
                }
                Ok(())
            }
            ExprNode::Ternary {
                left,
                middle,
                right,
                op_token1,
                op_token2,
            } => {
                let (TokenType::Question, TokenType::Colon) = (
                    self.tokens[*op_token1].token_type,
                    self.tokens[*op_token2].token_type,
                ) else {
                    unreachable!();
                };
                self.visit_expr(*left)?;

                let else_jump = self.write_op(InputOpcode::JumpIfFalse, line)?;
                // Need to pop expression result
                self.write_op(InputOpcode::Pop, line)?;
                self.visit_expr(*middle)?;

                let else_line = self.tokens[*op_token2].starting_line;
                let end_jump = self.write_op(InputOpcode::Jump, else_line)?;

                // Patch in the initial jump to the else branch
                self.patch_jump_next(else_jump)?;
                self.write_op(InputOpcode::Pop, else_line)?;
                self.visit_expr(*right)?;
                self.patch_jump_next(end_jump)
            }
            ExprNode::Grouping { expr, .. } => self.visit_expr(*expr),
            ExprNode::Literal { lit, .. } => {
                self.write_op(InputOpcode::Const(lit.clone()), line)?;
                Ok(())
            }
            ExprNode::Assignment { left, right, .. } => {
                self.visit_expr(*right)?;
                let var = self.tokens[*left].get_str(self.src).to_string();
                match self.resolve_local(&var)? {
                    Resolution::Local(slot) => self.write_op(InputOpcode::SetLocal(slot), line)?,
                    Resolution::Upvalue(slot) => {
                        self.write_op(InputOpcode::SetUpvalue(slot), line)?
                    }
                    Resolution::Global => self.write_op(InputOpcode::SetGlobal(var), line)?,
                };
                Ok(())
            }
            ExprNode::Variable { token } => {
                let var = self.tokens[*token].get_str(self.src).to_string();
                match self.resolve_local(&var)? {
                    Resolution::Local(slot) => self.write_op(InputOpcode::GetLocal(slot), line)?,
                    Resolution::Upvalue(slot) => {
                        self.write_op(InputOpcode::GetUpvalue(slot), line)?
                    }
                    Resolution::Global => self.write_op(InputOpcode::GetGlobal(var), line)?,
                };
                Ok(())
            }
            ExprNode::Call { expr, args, .. } => {
                for arg in args.call_exprs.iter() {
                    self.visit_expr(*arg)?;
                }
                self.visit_expr(*expr)?;
                self.write_op(
                    InputOpcode::Call(args.call_exprs.len().try_into().unwrap()),
                    line,
                )?;
                Ok(())
            }
            ExprNode::Get { left, right, .. } => {
                let right_tok = &self.tokens[*right];
                let sel = right_tok.get_str(self.src).to_string();
                self.visit_expr(*left)?;
                self.write_op(InputOpcode::GetProperty(sel), right_tok.starting_line)?;
                Ok(())
            }
            ExprNode::Set { left, right, .. } => {
                let ExprNode::Get {
                    left: get_left,
                    right: get_right,
                    ..
                } = &self.exprs[*left]
                else {
                    unreachable!()
                };
                self.visit_expr(*get_left)?;
                self.visit_expr(*right)?;
                let right_tok = &self.tokens[*get_right];
                let sel = right_tok.get_str(self.src).to_string();
                self.write_op(InputOpcode::SetProperty(sel), right_tok.starting_line)?;
                Ok(())
            }
            ExprNode::This { .. } => {
                let name = "this";
                match self.resolve_local(name)? {
                    Resolution::Local(slot) => self.write_op(InputOpcode::GetLocal(slot), line)?,
                    Resolution::Upvalue(slot) => {
                        self.write_op(InputOpcode::GetUpvalue(slot), line)?
                    }
                    Resolution::Global => {
                        // should error here
                        todo!()
                    }
                };
                Ok(())
            }
            ExprNode::Super { method, .. } => {
                let name = "super";
                match self.resolve_local(name)? {
                    Resolution::Upvalue(slot) => {
                        self.write_op(InputOpcode::GetUpvalue(slot), line)?
                    }
                    Resolution::Local(_) => {
                        todo!()
                    }
                    Resolution::Global => {
                        // should error here
                        todo!("global")
                    }
                };
                let method_name = self.tokens[*method].get_str(self.src).into();
                self.write_op(InputOpcode::GetMethod(method_name), line)?;
                Ok(())
            }

            ExprNode::ArrayIndex { left, index, .. } => {
                self.visit_expr(*left)?;
                self.visit_expr(*index)?;
                self.write_op(InputOpcode::ArrayGet, line)?;
                Ok(())
            }
            ExprNode::ArraySet {
                left,
                right,
                ..
            } => {
                let ExprNode::ArrayIndex { left, index, .. } = &self.exprs[*left] else {
                    unreachable!()
                };
                self.visit_expr(*left)?;
                self.visit_expr(*index)?;
                self.visit_expr(*right)?;
                self.write_op(InputOpcode::ArraySet, line)?;
                Ok(())
            },
            ExprNode::ArrayLiteral {
                elements,
                ..
            } => {
                // Visit in reverse order so the first element is on the top of the stack
                for element in elements.iter().rev() {
                    self.visit_expr(*element)?;
                }
                self.write_op(InputOpcode::Array(elements.len()), line)?;
                Ok(())
            },
        }
    }
    fn visit_stmt(&mut self, stmt: StmtNodeRef) -> Result<(), CompilerError> {
        match &self.stmts[stmt] {
            StmtNode::VarDecl {
                identifier, rhs, ..
            } => {
                let line = self.tokens[*identifier].starting_line;
                let identifier: Rc<str> = self.tokens[*identifier].get_str(self.src).into();
                self.declare_var(identifier.clone())?;
                match rhs {
                    Some(VarDeclRhs { expr, .. }) => {
                        self.visit_expr(*expr)?;
                    }
                    None => {
                        self.write_op(InputOpcode::Const(Lit::Nil), line)?;
                    }
                }
                self.define_var(identifier, line)
            }
            StmtNode::FunDecl { inner, .. } => {
                let StmtNode::Function {
                    ident,
                    params,
                    block,
                    ..
                } = &self.stmts[*inner]
                else {
                    unreachable!()
                };
                let params_len = params
                    .len()
                    .try_into()
                    .map_err(|_| CompilerError::TempErr("Too many args to function"))?;
                let ident_token = &self.tokens[*ident];
                let fun_line = ident_token.starting_line;
                let fun_name = ident_token.get_str(self.src).to_string();
                self.declare_fun(fun_name.clone().into())?;

                self.chunk_writer
                    .start_new_function()
                    .map_err(CompilerError::ChunkWriteError)?;
                let curr_scope = std::mem::take(&mut self.locals);
                let curr_upvalues = std::mem::take(&mut self.upvalues);
                self.function_nonlocal_scopes
                    .push((curr_scope, curr_upvalues));

                // If we're in a closure inside a class, it's ok if we return from an inner
                // function. We still need to restore after the function is compiled, since it's
                // not ok outside of the function.
                let old_in_initializer = std::mem::replace(&mut self.in_initializer, false);
                self.begin_scope();
                for param in params {
                    let param_name: Rc<str> = self.tokens[*param].get_str(self.src).into();
                    // line doesn't matter since this will always be local
                    self.declare_var(param_name.clone())?;
                    self.define_var(param_name, 0)?;
                }

                {
                    // Visit the inner block. We don't actually visit it so that we can avoid
                    // pushing an extra scope.
                    let StmtNode::Block { statements, .. } = &self.stmts[*block] else {
                        unreachable!();
                    };
                    for stmt in statements {
                        self.visit_stmt(*stmt)?;
                    }
                }

                let end_line = self.stmts[*block]
                    .right_token(self.tokens, self.exprs, self.stmts)
                    .starting_line;

                // Reset scopes back to the current one, and commit the function.
                self.end_scope(end_line, false)?;
                let (locals, mut upvalues) = self.function_nonlocal_scopes.pop().unwrap();
                self.locals = locals;
                std::mem::swap(&mut self.upvalues, &mut upvalues);
                self.in_initializer = old_in_initializer;

                let span = self
                    .chunk_writer
                    .commit_current_function(end_line)
                    .map_err(CompilerError::ChunkWriteError)?;

                let name_idx = self
                    .chunk_writer
                    .write_str(fun_name.clone())
                    .map_err(CompilerError::ChunkWriteError)?;

                let function_idx = self
                    .chunk_writer
                    .write_object(ConstObject::Function {
                        arity: params_len,
                        name: name_idx,
                        span: span.clone(),
                        captures: upvalues.len().try_into().unwrap(),
                    })
                    .map_err(CompilerError::ChunkWriteError)?;

                // Index of the final object, either the closure object (containing the upvalues),
                // or the raw function object if there are no upvalues.
                if !upvalues.is_empty() {
                    let upvalues = upvalues
                        .into_iter()
                        .map(|val| match val.location {
                            UpvalueLocation::EnclosingLocal(slot) => ConstUpvalueRef::Local(slot),
                            UpvalueLocation::EnclosingUpvalue(slot) => {
                                ConstUpvalueRef::Upvalue(slot)
                            }
                        })
                        .collect();
                    self.write_op(InputOpcode::Closure((function_idx, upvalues)), fun_line)?;
                } else {
                    // No upvalues, can use a direct function object
                    self.write_op(InputOpcode::ConstObj(function_idx), fun_line)?;
                };
                self.define_var(fun_name.into(), end_line)?;
                Ok(())
            }
            StmtNode::ClassDecl {
                ident,
                superclass,
                funs,
                right_brace,
                ..
            } => {
                let line = self.tokens[*right_brace].starting_line;
                let name = self.tokens[*ident].get_str(self.src).to_string();
                let str_idx = self
                    .chunk_writer
                    .write_str(name.clone())
                    .map_err(CompilerError::ChunkWriteError)?;
                let class_obj = self
                    .chunk_writer
                    .write_object(ConstObject::Class {
                        name: str_idx,
                        methods: Vec::new(),
                    })
                    .map_err(CompilerError::ChunkWriteError)?;
                // It's easier to declare the var locally, then re-get it for scoping reasons.
                self.declare_fun(name.clone().into())?;
                self.write_op(InputOpcode::ConstObj(class_obj), line)?;
                self.define_var(name.clone().into(), line)?;

                // Add new, temporary scope for locals so that we can put super into it.
                self.begin_scope();
                if let Some(superclass) = superclass {
                    let super_name = self.tokens[*superclass].get_str(self.src);
                    match self.resolve_local(super_name)? {
                        Resolution::Local(slot) => {
                            self.write_op(InputOpcode::GetLocal(slot), line)?
                        }
                        Resolution::Upvalue(slot) => {
                            self.write_op(InputOpcode::GetUpvalue(slot), line)?
                        }
                        Resolution::Global => {
                            self.write_op(InputOpcode::GetGlobal(super_name.to_string()), line)?
                        }
                    };
                    self.declare_var("super".into())?;
                    self.define_var("super".into(), line)?;
                }

                // re-get ourselves
                match self.resolve_local(&name)? {
                    Resolution::Local(slot) => self.write_op(InputOpcode::GetLocal(slot), line)?,
                    Resolution::Global => {
                        self.write_op(InputOpcode::GetGlobal(name.clone()), line)?
                    }
                    Resolution::Upvalue(_) => unreachable!(),
                };
                self.declare_var(name.clone().into())?;
                self.define_var(name.clone().into(), line)?;
                if superclass.is_some() {
                    self.write_op(InputOpcode::Inherit, line)?;
                }

                // Add methods to class:
                // TODO: try to refactor into one shared method for function declaration, the
                // annoying part is that there are many slight differences interspersed throughout
                // the body.
                for method in funs {
                    let StmtNode::Function {
                        ident,
                        params,
                        block,
                        ..
                    } = &self.stmts[*method]
                    else {
                        unreachable!()
                    };
                    let params_len = params
                        .len()
                        .try_into()
                        .map_err(|_| CompilerError::TempErr("Too many args to function"))?;
                    let ident_token = &self.tokens[*ident];
                    let fun_line = ident_token.starting_line;
                    let fun_name = ident_token.get_str(self.src).to_string();

                    self.chunk_writer
                        .start_new_function()
                        .map_err(CompilerError::ChunkWriteError)?;
                    let curr_scope = std::mem::take(&mut self.locals);
                    let curr_upvalues = std::mem::take(&mut self.upvalues);
                    self.function_nonlocal_scopes
                        .push((curr_scope, curr_upvalues));
                    self.begin_scope();

                    for param in params {
                        let param_name: Rc<str> = self.tokens[*param].get_str(self.src).into();
                        // line doesn't matter since this will always be local
                        self.declare_var(param_name.clone())?;
                        self.define_var(param_name, 0)?;
                    }

                    // Add this param for methods. Counterintuitively, we write this last since it
                    // matches the way it's actually called, where the method is at the top of the
                    // stack when it is called.
                    self.declare_var("this".into())?;
                    self.define_var("this".into(), 0)?;

                    let end_line = self.stmts[*block]
                        .right_token(self.tokens, self.exprs, self.stmts)
                        .starting_line;

                    {
                        let old_in_class = self.in_class;
                        self.in_class = true;

                        // If the function is named "init", we are in an initializer.
                        let old_in_initializer =
                            std::mem::replace(&mut self.in_initializer, fun_name == "init");
                        // Visit the inner block. We don't actually visit it so that we can avoid
                        // pushing an extra scope.
                        let StmtNode::Block { statements, .. } = &self.stmts[*block] else {
                            unreachable!();
                        };
                        for stmt in statements {
                            self.visit_stmt(*stmt)?;
                        }
                        if self.in_initializer {
                            let this_slot = match self.resolve_local("this")? {
                                Resolution::Local(slot) => slot,
                                Resolution::Upvalue(_) | Resolution::Global => unreachable!(),
                            };
                            self.write_op(InputOpcode::GetLocal(this_slot), end_line)?;
                            self.write_op(InputOpcode::Return, end_line)?;
                        }
                        self.in_initializer = old_in_initializer;
                        self.in_class = old_in_class;
                    }

                    // Reset scopes back to the current one, and commit the function.
                    self.end_scope(end_line, false)?;
                    let (locals, mut upvalues) = self.function_nonlocal_scopes.pop().unwrap();
                    self.locals = locals;
                    std::mem::swap(&mut self.upvalues, &mut upvalues);

                    let span = self
                        .chunk_writer
                        .commit_current_function(end_line)
                        .map_err(CompilerError::ChunkWriteError)?;

                    let name_idx = self
                        .chunk_writer
                        .write_str(fun_name.clone())
                        .map_err(CompilerError::ChunkWriteError)?;

                    let function_idx = self
                        .chunk_writer
                        .write_object(ConstObject::Function {
                            arity: params_len,
                            name: name_idx,
                            span: span.clone(),
                            captures: upvalues.len().try_into().unwrap(),
                        })
                        .map_err(CompilerError::ChunkWriteError)?;

                    // Index of the final object, either the closure object (containing the upvalues),
                    // or the raw function object if there are no upvalues.
                    if !upvalues.is_empty() {
                        let upvalues = upvalues
                            .into_iter()
                            .map(|val| match val.location {
                                UpvalueLocation::EnclosingLocal(slot) => {
                                    ConstUpvalueRef::Local(slot)
                                }
                                UpvalueLocation::EnclosingUpvalue(slot) => {
                                    ConstUpvalueRef::Upvalue(slot)
                                }
                            })
                            .collect();
                        self.write_op(InputOpcode::Closure((function_idx, upvalues)), fun_line)?;
                        self.write_op(InputOpcode::AddMethod, fun_line)?;
                    } else {
                        // No upvalues, can use a direct function object and store in class obj
                        // directly
                        let class_obj = self
                            .chunk_writer
                            .get_object_mut(class_obj)
                            .map_err(CompilerError::ChunkWriteError)?;
                        let ConstObject::Class { methods, .. } = class_obj else {
                            unreachable!()
                        };
                        methods.push(function_idx);
                    };
                }
                self.end_scope(line, true)?;
                Ok(())
            }
            StmtNode::Function { .. } => {
                unreachable!()
            }
            StmtNode::Print {
                print_token, expr, ..
            } => {
                let line = self.tokens[*print_token].starting_line;
                self.visit_expr(*expr)?;
                self.write_op(InputOpcode::Print, line)?;
                Ok(())
            }
            StmtNode::Expr {
                expr,
                semicolon_token,
            } => {
                self.visit_expr(*expr)?;
                let line = self.tokens[*semicolon_token].starting_line;
                self.write_op(InputOpcode::Pop, line)?;
                Ok(())
            }
            StmtNode::Block {
                statements,
                right_brace,
                ..
            } => {
                self.begin_scope();
                for stmt in statements {
                    self.visit_stmt(*stmt)?;
                }
                let rb_line = self.tokens[*right_brace].starting_line;
                self.end_scope(rb_line, true)
            }
            StmtNode::If {
                condition,
                right_paren,
                then_branch,
                else_token,
                else_branch,
                ..
            } => {
                self.visit_expr(*condition)?;
                let rp_line = self.tokens[*right_paren].starting_line;
                let else_jump = self.write_op(InputOpcode::JumpIfFalse, rp_line)?;
                // Need to pop expression result
                self.write_op(InputOpcode::Pop, rp_line)?;
                self.visit_stmt(*then_branch)?;

                // We need an else branch no matter what, to pop off the branch condition result
                let else_line = if let Some(else_token) = else_token {
                    self.tokens[*else_token].starting_line
                } else {
                    self.stmts[*then_branch]
                        .right_token(self.tokens, self.exprs, self.stmts)
                        .starting_line
                };
                let end_jump = self.write_op(InputOpcode::Jump, else_line)?;

                // Patch in the initial jump to the else branch
                self.patch_jump_next(else_jump)?;
                self.write_op(InputOpcode::Pop, rp_line)?;
                if let Some(else_branch) = else_branch {
                    self.visit_stmt(*else_branch)?;
                }
                self.patch_jump_next(end_jump)
            }
            StmtNode::While { cond, body, .. } => {
                let head_line = self.exprs[*cond].line(self.tokens, self.exprs);
                let loop_head: u32 = self.chunk_writer.get_current_local_ip();
                self.visit_expr(*cond)?;
                let exit_branch = self.write_op(InputOpcode::JumpIfFalse, head_line)?;
                self.write_op(InputOpcode::Pop, head_line)?;
                self.visit_stmt(*body)?;

                let tail_line = self.stmts[*body]
                    .right_token(self.tokens, self.exprs, self.stmts)
                    .starting_line;
                let loop_branch = self.write_op(InputOpcode::Jump, tail_line)?;
                self.patch_jump(loop_branch, loop_head)?;

                self.patch_jump_next(exit_branch)?;
                self.write_op(InputOpcode::Pop, tail_line)?;
                Ok(())
            }
            StmtNode::For {
                initializer,
                condition,
                condition_semicolon,
                increment,
                right_paren,
                body,
                ..
            } => {
                self.begin_scope();
                let head_line = self.tokens[*right_paren].starting_line;
                let end_line = self.stmts[*body]
                    .right_token(self.tokens, self.exprs, self.stmts)
                    .starting_line;
                match initializer {
                    ForStmtInitializer::VarDecl(stmt) | ForStmtInitializer::ExprStmt(stmt) => {
                        self.visit_stmt(*stmt)
                    }
                    ForStmtInitializer::Semicolon(_) => Ok(()),
                }?;
                let loop_head: u32 = self.chunk_writer.get_current_local_ip();

                if let Some(condition) = condition {
                    self.visit_expr(*condition)?;
                } else {
                    let cond_line = self.tokens[*condition_semicolon].starting_line;
                    self.write_op(InputOpcode::Const(Lit::Bool(true)), cond_line)?;
                }
                let exit_branch = self.write_op(InputOpcode::JumpIfFalse, head_line)?;
                self.write_op(InputOpcode::Pop, head_line)?;

                self.visit_stmt(*body)?;
                if let Some(increment) = increment {
                    self.visit_expr(*increment)?;
                    self.write_op(InputOpcode::Pop, head_line)?;
                }
                let tail_line = self.stmts[*body]
                    .right_token(self.tokens, self.exprs, self.stmts)
                    .starting_line;
                let tail_branch = self.write_op(InputOpcode::Jump, tail_line)?;
                self.patch_jump(tail_branch, loop_head)?;
                self.patch_jump_next(exit_branch)?;

                self.write_op(InputOpcode::Pop, head_line)?;
                self.end_scope(end_line, true)
            }
            StmtNode::Return {
                return_token,
                value,
                ..
            } => {
                if self.function_nonlocal_scopes.is_empty() {
                    // We are not in a function, so we should not allow returns!
                    return Err(CompilerError::TempErr("Cannot return from global scope!"));
                }
                if self.in_initializer && value.is_some() {
                    return Err(CompilerError::TempErr(
                        "Cannot return from initializer with a value!",
                    ));
                }
                let line = self.tokens[*return_token].starting_line;
                match value {
                    Some(expr) => self.visit_expr(*expr)?,
                    None => {
                        if self.in_initializer {
                            let this_slot = match self.resolve_local("this")? {
                                Resolution::Local(slot) => slot,
                                Resolution::Upvalue(_) | Resolution::Global => unreachable!(),
                            };
                            self.write_op(InputOpcode::GetLocal(this_slot), line)?;
                        } else {
                            self.write_op(InputOpcode::Const(Lit::Nil), line)?;
                        }
                    }
                };
                self.write_op(InputOpcode::Return, line)?;
                Ok(())
            }
        }
    }
}

pub fn compile_expr(
    src: &[u8],
    tokens: &TokenArena,
    exprs: &ExprArena,
    root_expr: ExprNodeRef,
) -> Result<Chunk, CompilerError> {
    let fake_stmts = StmtArena::new();
    let mut state = CompilerState {
        src,
        tokens,
        exprs,
        stmts: &fake_stmts,
        chunk_writer: ChunkWriter::default(),
        curr_scope_depth: 0,
        in_class: false,
        in_initializer: false,
        locals: Vec::new(),
        function_nonlocal_scopes: Vec::new(),
        upvalues: Vec::new(),
    };
    state.visit_expr(root_expr)?;
    state.write_op(InputOpcode::Print, 0)?;
    state.write_op(InputOpcode::Const(Lit::Nil), 0)?;
    state.write_op(InputOpcode::Return, 0)?;

    state
        .chunk_writer
        .commit_chunk()
        .map_err(CompilerError::ChunkWriteError)
}

pub fn compile(
    src: &[u8],
    tokens: &TokenArena,
    exprs: &ExprArena,
    stmts: &StmtArena,
    root_stmts: &[StmtNodeRef],
) -> Result<Chunk, CompilerError> {
    let mut state = CompilerState {
        src,
        tokens,
        exprs,
        stmts,
        chunk_writer: ChunkWriter::default(),
        curr_scope_depth: 0,
        in_class: false,
        in_initializer: false,
        locals: Vec::new(),
        function_nonlocal_scopes: Vec::new(),
        upvalues: Vec::new(),
    };
    for stmt in root_stmts {
        state.visit_stmt(*stmt)?;
    }

    state.write_op(InputOpcode::Const(Lit::Nil), 0)?;
    state.write_op(InputOpcode::Return, 0)?;

    state
        .chunk_writer
        .commit_chunk()
        .map_err(CompilerError::ChunkWriteError)
}
