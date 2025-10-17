use annotate_snippets::{Level, Message, Snippet};

use crate::index_arena::IndexArena;
use crate::make_u32_index_type;
use crate::tokenizer::{Token, TokenArena, TokenRef, TokenType};
use std::ops::Range;

struct ParserState<'tokens> {
    src: &'tokens [u8],
    tokens: &'tokens TokenArena,
    cursor: TokenRef,
    stmt_nodes: StmtArena,
    expr_nodes: ExprArena,
    root_nodes: Vec<StmtNodeRef>,
    errors: Vec<ParseErrInner>,
}

pub struct ParserOutput {
    pub exprs: ExprArena,
    pub statements: StmtArena,
    pub root_statements: Vec<StmtNodeRef>,
}

pub type StmtArena = IndexArena<StmtNodeRef, StmtNode>;
pub type ExprArena = IndexArena<ExprNodeRef, ExprNode>;

make_u32_index_type!(StmtNodeRef);
make_u32_index_type!(ExprNodeRef);

macro_rules! match_next_or_error {
    ($self:ident, $name:ident, $token_types:pat, $err:expr $(,)?) => {
        let Some(($name, _)) = $self.next_token_if(|t| matches!(t.token_type, $token_types)) else {
            return Err($err);
        };
    };
}

impl<'t> ParserState<'t> {
    pub fn new(src: &'t [u8], tokens: &'t TokenArena) -> Self {
        ParserState {
            src,
            tokens,
            cursor: 0.into(),
            stmt_nodes: StmtArena::new(),
            expr_nodes: ExprArena::new(),
            root_nodes: Vec::new(),
            errors: Vec::new(),
        }
    }

    fn new_expr_node(&mut self, nt: ExprNode) -> ExprNodeRef {
        self.expr_nodes.push(nt).unwrap()
    }

    fn new_stmt_node(&mut self, nt: StmtNode) -> StmtNodeRef {
        self.stmt_nodes.push(nt).unwrap()
    }

    fn is_at_end(&self) -> bool {
        usize::from(self.cursor) >= self.tokens.len()
    }

    fn next_token(&mut self) -> Option<(TokenRef, &Token)> {
        if usize::from(self.cursor) >= self.tokens.len() {
            None
        } else {
            let tok = &self.tokens[self.cursor];
            self.cursor = self.cursor + 1;
            Some((self.cursor - 1, tok))
        }
    }

    fn next_token_if<F: FnOnce(&Token) -> bool>(&mut self, f: F) -> Option<(TokenRef, &Token)> {
        if usize::from(self.cursor) >= self.tokens.len() {
            None
        } else {
            let maybe_next = &self.tokens[self.cursor];
            if f(maybe_next) {
                self.cursor = self.cursor + 1;
                Some((self.cursor - 1, maybe_next))
            } else {
                None
            }
        }
    }

    fn peek(&self) -> Option<(TokenRef, &Token)> {
        if usize::from(self.cursor) >= self.tokens.len() {
            None
        } else {
            let tok = &self.tokens[self.cursor];
            Some((self.cursor, tok))
        }
    }

    fn output(self) -> ParserOutput {
        ParserOutput {
            exprs: self.expr_nodes,
            statements: self.stmt_nodes,
            root_statements: self.root_nodes,
        }
    }

    // TODO: Better sync logic involving newlines?
    fn synchronize(&mut self) {
        while let Some((_, token)) = self.peek() {
            match token.token_type {
                TokenType::Semicolon => {
                    // Restart at next token
                    self.next_token();
                    break;
                }
                TokenType::Class
                | TokenType::Fun
                | TokenType::Var
                | TokenType::If
                | TokenType::While
                | TokenType::Print
                | TokenType::Return => break,
                _ => {
                    self.next_token();
                }
            }
        }
    }

    fn declaration(&mut self) -> Result<StmtNodeRef, ParseErrInner> {
        let (_, next) = self.peek().unwrap();
        match next.token_type {
            TokenType::Var => self.var_declaration(),
            TokenType::Fun => self.fun_declaration(),
            TokenType::Class => self.class_declaration(),
            _ => self.statement(),
        }
    }

    fn fun_declaration(&mut self) -> Result<StmtNodeRef, ParseErrInner> {
        let fun_token = self.next_token().unwrap().0;
        let inner = self.fun_decl_inner()?;
        Ok(self.new_stmt_node(StmtNode::FunDecl { fun_token, inner }))
    }

    fn var_declaration(&mut self) -> Result<StmtNodeRef, ParseErrInner> {
        let var_token = self.next_token().unwrap().0;
        match_next_or_error!(
            self,
            identifier,
            TokenType::Identifier,
            ParseErrInner::TempErr("var decl ident missing")
        );
        let rhs =
            if let Some((equals, _)) = self.next_token_if(|t| t.token_type == TokenType::Equal) {
                let expr = self.expression()?;
                Some(VarDeclRhs { equals, expr })
            } else {
                None
            };

        match_next_or_error!(
            self,
            semicolon_token,
            TokenType::Semicolon,
            ParseErrInner::TempErr("var decl semicolon missing")
        );
        Ok(self.new_stmt_node(StmtNode::VarDecl {
            var_token,
            identifier,
            rhs,
            semicolon_token,
        }))
    }

    fn class_declaration(&mut self) -> Result<StmtNodeRef, ParseErrInner> {
        let (class_token, _) = self.next_token().unwrap();
        match_next_or_error!(
            self,
            identifier,
            TokenType::Identifier,
            ParseErrInner::TempErr("class decl ident missing")
        );

        let (left_than, superclass) =
            if let Some((left_than, _)) = self.next_token_if(|t| t.token_type == TokenType::Less) {
                match_next_or_error!(
                    self,
                    superclass,
                    TokenType::Identifier,
                    ParseErrInner::TempErr("class decl super missing")
                );
                (Some(left_than), Some(superclass))
            } else {
                (None, None)
            };

        match_next_or_error!(
            self,
            left_brace,
            TokenType::LeftBrace,
            ParseErrInner::TempErr("class decl { missing")
        );

        let mut funs = Vec::new();
        while self
            .peek()
            .is_none_or(|(_, t)| t.token_type != TokenType::RightBrace)
        {
            funs.push(self.fun_decl_inner()?);
        }

        match_next_or_error!(
            self,
            right_brace,
            TokenType::RightBrace,
            ParseErrInner::TempErr("class decl } missing")
        );
        Ok(self.new_stmt_node(StmtNode::ClassDecl {
            class_token,
            ident: identifier,
            left_brace,
            funs,
            right_brace,
            left_than,
            superclass,
        }))
    }

    fn fun_decl_inner(&mut self) -> Result<StmtNodeRef, ParseErrInner> {
        match_next_or_error!(
            self,
            ident,
            TokenType::Identifier,
            ParseErrInner::TempErr("fun ident missing")
        );
        match_next_or_error!(
            self,
            left_paren,
            TokenType::LeftParen,
            ParseErrInner::TempErr("fun left paren missing")
        );
        let mut params = Vec::new();
        let mut commas = Vec::new();
        if self
            .peek()
            .is_some_and(|(_, t)| t.token_type != TokenType::RightParen)
        {
            loop {
                if params.len() > 255 {
                    return Err(ParseErrInner::TempErr("fun decl more than 255 args"));
                }
                params.push(self.next_token().unwrap().0);
                match self.next_token_if(|t| t.token_type == TokenType::Comma) {
                    Some((comma, _)) => commas.push(comma),
                    None => break,
                }
            }
        }
        match_next_or_error!(
            self,
            right_paren,
            TokenType::RightParen,
            ParseErrInner::TempErr("fun right paren missing")
        );
        if self
            .peek()
            .is_none_or(|(_, t)| t.token_type != TokenType::LeftBrace)
        {
            return Err(ParseErrInner::TempErr("fun left brace missing"));
        }
        let block = self.block()?;
        Ok(self.new_stmt_node(StmtNode::Function {
            ident,
            left_paren,
            params,
            commas,
            right_paren,
            block,
        }))
    }

    fn statement(&mut self) -> Result<StmtNodeRef, ParseErrInner> {
        let (_, next) = self.peek().unwrap();
        match next.token_type {
            TokenType::Print => self.print(),
            TokenType::LeftBrace => self.block(),
            TokenType::While => self.while_stmt(),
            TokenType::For => self.for_stmt(),
            TokenType::If => self.if_stmt(),
            TokenType::Return => self.return_stmt(),
            _ => self.expression_statement(),
        }
    }

    fn block(&mut self) -> Result<StmtNodeRef, ParseErrInner> {
        let (left_brace, _) = self.next_token().unwrap();

        let mut statements = Vec::new();
        while self
            .peek()
            .is_some_and(|(_, tok)| tok.token_type != TokenType::RightBrace)
        {
            match self.declaration() {
                Ok(node) => statements.push(node),
                Err(e) => {
                    self.errors.push(e);
                    self.synchronize();
                }
            }
        }

        match_next_or_error!(
            self,
            right_brace,
            TokenType::RightBrace,
            ParseErrInner::TempErr("expected right brace after block")
        );

        Ok(self.new_stmt_node(StmtNode::Block {
            left_brace,
            right_brace,
            statements,
        }))
    }

    fn print(&mut self) -> Result<StmtNodeRef, ParseErrInner> {
        let token = self.next_token().unwrap().0;
        let expr = self.expression()?;
        match_next_or_error!(
            self,
            semicolon_token,
            TokenType::Semicolon,
            ParseErrInner::TempErr("print expected semicolon")
        );
        Ok(self.new_stmt_node(StmtNode::Print {
            print_token: token,
            expr,
            semicolon_token,
        }))
    }

    fn while_stmt(&mut self) -> Result<StmtNodeRef, ParseErrInner> {
        let while_token = self.next_token().unwrap().0;

        match_next_or_error!(
            self,
            left_paren,
            TokenType::LeftParen,
            ParseErrInner::TempErr("while stmt left paren")
        );

        let cond = self.expression()?;
        match_next_or_error!(
            self,
            right_paren,
            TokenType::RightParen,
            ParseErrInner::TempErr("while stmt right paren")
        );

        let body = self.statement()?;
        Ok(self.new_stmt_node(StmtNode::While {
            while_token,
            left_paren,
            cond,
            right_paren,
            body,
        }))
    }

    fn for_stmt(&mut self) -> Result<StmtNodeRef, ParseErrInner> {
        let for_token = self.next_token().unwrap().0;

        match_next_or_error!(
            self,
            left_paren,
            TokenType::LeftParen,
            ParseErrInner::TempErr("for stmt left paren")
        );

        let initializer = match self.peek().map(|(_, t)| t.token_type) {
            Some(TokenType::Var) => ForStmtInitializer::VarDecl(self.var_declaration()?),
            Some(TokenType::Semicolon) => {
                ForStmtInitializer::Semicolon(self.next_token().unwrap().0)
            }
            Some(_) => ForStmtInitializer::ExprStmt(self.expression_statement()?),
            None => return Err(ParseErrInner::TempErr("for stmt init EOF")),
        };
        let condition = if self
            .peek()
            .is_some_and(|(_, t)| t.token_type != TokenType::Semicolon)
        {
            Some(self.expression()?)
        } else {
            None
        };

        match_next_or_error!(
            self,
            condition_semicolon,
            TokenType::Semicolon,
            ParseErrInner::TempErr("for condition semicolon")
        );

        let increment = if self
            .peek()
            .is_some_and(|(_, t)| t.token_type != TokenType::RightParen)
        {
            Some(self.expression()?)
        } else {
            None
        };

        match_next_or_error!(
            self,
            right_paren,
            TokenType::RightParen,
            ParseErrInner::TempErr("while stmt right paren")
        );

        let body = self.statement()?;
        Ok(self.new_stmt_node(StmtNode::For {
            for_token,
            left_paren,
            initializer,
            condition,
            condition_semicolon,
            increment,
            right_paren,
            body,
        }))
    }

    fn if_stmt(&mut self) -> Result<StmtNodeRef, ParseErrInner> {
        let (if_token, _) = self.next_token().unwrap();
        match_next_or_error!(
            self,
            left_paren,
            TokenType::LeftParen,
            ParseErrInner::TempErr("missing if stmt left paren")
        );
        let condition = self.expression()?;
        match_next_or_error!(
            self,
            right_paren,
            TokenType::RightParen,
            ParseErrInner::TempErr("missing if stmt right paren")
        );
        let then_branch = self.statement()?;
        if let Some((else_token, _)) = self.next_token_if(|t| t.token_type == TokenType::Else) {
            let else_branch = self.statement()?;
            Ok(self.new_stmt_node(StmtNode::If {
                if_token,
                left_paren,
                condition,
                right_paren,
                then_branch,
                else_token: Some(else_token),
                else_branch: Some(else_branch),
            }))
        } else {
            Ok(self.new_stmt_node(StmtNode::If {
                if_token,
                left_paren,
                condition,
                right_paren,
                then_branch,
                else_token: None,
                else_branch: None,
            }))
        }
    }

    fn return_stmt(&mut self) -> Result<StmtNodeRef, ParseErrInner> {
        let return_token = self.next_token().unwrap().0;
        let (value, semicolon_token) =
            match self.next_token_if(|t| t.token_type == TokenType::Semicolon) {
                Some((semicolon_token, _)) => (None, semicolon_token),
                None => {
                    let value = self.expression()?;
                    match_next_or_error!(
                        self,
                        semicolon_token,
                        TokenType::Semicolon,
                        ParseErrInner::TempErr("return statement expected semicolon")
                    );
                    (Some(value), semicolon_token)
                }
            };
        Ok(self.new_stmt_node(StmtNode::Return {
            return_token,
            value,
            semicolon_token,
        }))
    }

    fn expression_statement(&mut self) -> Result<StmtNodeRef, ParseErrInner> {
        let expr = self.expression()?;

        match_next_or_error!(
            self,
            semicolon_token,
            TokenType::Semicolon,
            ParseErrInner::EvalStmtMissingSemicolon(expr),
        );

        Ok(self.new_stmt_node(StmtNode::Expr {
            expr,
            semicolon_token,
        }))
    }

    fn expression(&mut self) -> Result<ExprNodeRef, ParseErrInner> {
        self.comma()
    }

    // Challenge Extensions:
    // 6.1: Comma:
    fn comma(&mut self) -> Result<ExprNodeRef, ParseErrInner> {
        let mut expr = self.assignment()?;
        while let Some((op_token, _)) =
            self.next_token_if(|t| matches!(t.token_type, TokenType::Comma))
        {
            let right = self.assignment()?;
            expr = self.new_expr_node(ExprNode::Binary {
                left: expr,
                right,
                op_token,
            });
        }
        Ok(expr)
    }

    fn assignment(&mut self) -> Result<ExprNodeRef, ParseErrInner> {
        let expr = self.ternary()?;
        if let Some((equals, _)) = self.next_token_if(|t| matches!(t.token_type, TokenType::Equal))
        {
            let value = self.assignment()?;
            match &self.expr_nodes[expr] {
                ExprNode::Variable { token } => Ok(self.new_expr_node(ExprNode::Assignment {
                    left: *token,
                    right: value,
                    equals,
                })),
                ExprNode::Get { .. } => Ok(self.new_expr_node(ExprNode::Set {
                    left: expr,
                    right: value,
                    equals,
                })),
                ExprNode::ArrayIndex { .. } => Ok(self.new_expr_node(ExprNode::ArraySet {
                    left: expr,
                    right: value,
                    equals,
                })),
                _ => Err(ParseErrInner::TempErr("assignment lhs is not variable")),
            }
        } else {
            Ok(expr)
        }
    }

    // Challenge Extensions:
    // 6.2 Ternary
    fn ternary(&mut self) -> Result<ExprNodeRef, ParseErrInner> {
        let mut expr = self.or()?;
        if let Some((op_token1, _)) =
            self.next_token_if(|t| matches!(t.token_type, TokenType::Question))
        {
            let middle = self.ternary()?;

            match_next_or_error!(
                self,
                op_token2,
                TokenType::Colon,
                ParseErrInner::ExpectedColon { left: expr, middle }
            );

            let right = self.ternary()?;
            expr = self.new_expr_node(ExprNode::Ternary {
                left: expr,
                middle,
                right,
                op_token1,
                op_token2,
            });
        }
        Ok(expr)
    }

    fn or(&mut self) -> Result<ExprNodeRef, ParseErrInner> {
        let mut expr = self.and()?;
        while let Some((op_token, _)) =
            self.next_token_if(|t| matches!(t.token_type, TokenType::Or))
        {
            let right = self.and()?;
            expr = self.new_expr_node(ExprNode::Binary {
                left: expr,
                right,
                op_token,
            })
        }
        Ok(expr)
    }

    fn and(&mut self) -> Result<ExprNodeRef, ParseErrInner> {
        let mut expr = self.equality()?;
        while let Some((op_token, _)) =
            self.next_token_if(|t| matches!(t.token_type, TokenType::And))
        {
            let right = self.equality()?;
            expr = self.new_expr_node(ExprNode::Binary {
                left: expr,
                right,
                op_token,
            })
        }
        Ok(expr)
    }
    // TODO: Can easily simplify the repetition but i'm lazyyyy
    fn equality(&mut self) -> Result<ExprNodeRef, ParseErrInner> {
        let mut expr = self.comparision()?;
        while let Some((op_token, _)) = self
            .next_token_if(|t| matches!(t.token_type, TokenType::BangEqual | TokenType::EqualEqual))
        {
            let right = self.comparision()?;
            expr = self.new_expr_node(ExprNode::Binary {
                left: expr,
                right,
                op_token,
            })
        }
        Ok(expr)
    }

    fn comparision(&mut self) -> Result<ExprNodeRef, ParseErrInner> {
        let mut expr = self.term()?;
        while let Some((op_token, _)) = self.next_token_if(|t| {
            matches!(
                t.token_type,
                TokenType::Greater
                    | TokenType::GreaterEqual
                    | TokenType::Less
                    | TokenType::LessEqual
            )
        }) {
            let right = self.term()?;
            expr = self.new_expr_node(ExprNode::Binary {
                left: expr,
                right,
                op_token,
            })
        }
        Ok(expr)
    }

    fn term(&mut self) -> Result<ExprNodeRef, ParseErrInner> {
        let mut expr = self.factor()?;
        while let Some((op_token, _)) =
            self.next_token_if(|t| matches!(t.token_type, TokenType::Minus | TokenType::Plus))
        {
            let right = self.factor()?;
            expr = self.new_expr_node(ExprNode::Binary {
                left: expr,
                right,
                op_token,
            })
        }
        Ok(expr)
    }

    fn factor(&mut self) -> Result<ExprNodeRef, ParseErrInner> {
        let mut expr = self.unary()?;
        while let Some((op_token, _)) =
            self.next_token_if(|t| matches!(t.token_type, TokenType::Star | TokenType::Slash))
        {
            let right = self.unary()?;
            expr = self.new_expr_node(ExprNode::Binary {
                left: expr,
                right,
                op_token,
            })
        }
        Ok(expr)
    }

    fn unary(&mut self) -> Result<ExprNodeRef, ParseErrInner> {
        if let Some((op_token, _)) =
            self.next_token_if(|t| matches!(t.token_type, TokenType::Bang | TokenType::Minus))
        {
            let right = self.unary()?;
            Ok(self.new_expr_node(ExprNode::Unary { right, op_token }))
        } else {
            self.call()
        }
    }

    fn call(&mut self) -> Result<ExprNodeRef, ParseErrInner> {
        let mut expr = self.primary()?;
        loop {
            match self.peek().map(|(_, t)| t.token_type) {
                Some(TokenType::LeftParen) => {
                    expr = self.finish_call(expr)?;
                }
                Some(TokenType::Dot) => {
                    let dot = self.next_token().unwrap().0;
                    let Some((ident, _)) =
                        self.next_token_if(|t| t.token_type == TokenType::Identifier)
                    else {
                        return Err(ParseErrInner::TempErr("Expected property name after '.'"));
                    };
                    expr = self.new_expr_node(ExprNode::Get {
                        left: expr,
                        dot,
                        right: ident,
                    })
                }
                // Array extension (index operation)
                Some(TokenType::LeftSquareBracket) => {
                    let left_bracket = self.next_token().unwrap().0;
                    let index = self.expression()?;
                    match_next_or_error!(
                        self,
                        right_bracket,
                        TokenType::RightSquareBracket,
                        ParseErrInner::TempErr("Expected '[' to complete array index.")
                    );
                    expr = self.new_expr_node(ExprNode::ArrayIndex {
                        left: expr,
                        left_bracket,
                        index,
                        right_bracket,
                    })
                }
                _ => break,
            }
        }
        Ok(expr)
    }

    fn finish_call(&mut self, expr: ExprNodeRef) -> Result<ExprNodeRef, ParseErrInner> {
        let left_paren = self.next_token().unwrap().0;
        let mut call_exprs = Vec::new();
        let mut commas = Vec::new();
        if self
            .peek()
            .is_some_and(|(_, t)| t.token_type != TokenType::RightParen)
        {
            loop {
                if call_exprs.len() > (1 << 24) - 1 {
                    return Err(ParseErrInner::TempErr("call with >=2^23 args"));
                }
                // calling expression() will allow for comma operator, which is not good here
                call_exprs.push(self.assignment()?);
                match self.next_token_if(|t| t.token_type == TokenType::Comma) {
                    Some((comma, _)) => commas.push(comma),
                    None => break,
                }
            }
        }
        match_next_or_error!(
            self,
            right_paren,
            TokenType::RightParen,
            ParseErrInner::TempErr("call missing right paren")
        );
        Ok(self.new_expr_node(ExprNode::Call {
            expr,
            left_paren,
            args: CallArgs { call_exprs, commas },
            right_paren,
        }))
    }

    fn primary(&mut self) -> Result<ExprNodeRef, ParseErrInner> {
        let Some((token_ref, _)) = self.next_token() else {
            return Err(ParseErrInner::ExpectedExpressionEOF);
        };
        let token = &self.tokens[token_ref];
        match token.token_type {
            TokenType::LeftParen => {
                let expr = self.expression()?;
                if let Some((right_paren, _)) =
                    self.next_token_if(|t| t.token_type == TokenType::RightParen)
                {
                    Ok(self.new_expr_node(ExprNode::Grouping {
                        expr,
                        left_paren: token_ref,
                        right_paren,
                    }))
                } else {
                    Err(ParseErrInner::ExpectedParen(expr))
                }
            }
            // Array extension (array literal)
            TokenType::LeftSquareBracket => {
                let mut elements = Vec::new();
                let mut commas = Vec::new();
                while self
                    .peek()
                    .is_some_and(|(_, t)| t.token_type != TokenType::RightSquareBracket)
                {
                    let elem = self.assignment()?;
                    elements.push(elem);
                    if let Some((comma, _)) =
                        self.next_token_if(|t| t.token_type == TokenType::Comma)
                    {
                        commas.push(comma);
                    } else {
                        break;
                    }
                }
                match_next_or_error!(
                    self,
                    right_bracket,
                    TokenType::RightSquareBracket,
                    ParseErrInner::TempErr("Expected right square bracket after array literal")
                );
                Ok(self.new_expr_node(ExprNode::ArrayLiteral {
                    left_bracket: token_ref,
                    right_bracket,
                    elements,
                    commas,
                }))
            }
            TokenType::Number => {
                let num_str = token.get_str(self.src);
                let num: f64 = num_str.parse().expect("Failed to parse tokenized number!");
                Ok(self.new_expr_node(ExprNode::Literal {
                    lit: Lit::Num(num),
                    token: token_ref,
                }))
            }
            TokenType::String => {
                let src_str = token.get_str_for_str(self.src);
                Ok(self.new_expr_node(ExprNode::Literal {
                    lit: Lit::String(src_str.to_string()),
                    token: token_ref,
                }))
            }
            TokenType::Nil => Ok(self.new_expr_node(ExprNode::Literal {
                lit: Lit::Nil,
                token: token_ref,
            })),
            TokenType::True => Ok(self.new_expr_node(ExprNode::Literal {
                lit: Lit::Bool(true),
                token: token_ref,
            })),
            TokenType::False => Ok(self.new_expr_node(ExprNode::Literal {
                lit: Lit::Bool(false),
                token: token_ref,
            })),
            TokenType::Identifier => {
                Ok(self.new_expr_node(ExprNode::Variable { token: token_ref }))
            }
            TokenType::This => Ok(self.new_expr_node(ExprNode::This { token: token_ref })),
            TokenType::Super => {
                match_next_or_error!(
                    self,
                    dot_token,
                    TokenType::Dot,
                    ParseErrInner::TempErr("super missing dot")
                );
                match_next_or_error!(
                    self,
                    method,
                    TokenType::Identifier,
                    ParseErrInner::TempErr("super missing method")
                );
                Ok(self.new_expr_node(ExprNode::Super {
                    super_token: token_ref,
                    dot_token,
                    method,
                }))
            }
            _ => Err(ParseErrInner::UnhandledToken(token_ref)),
        }
    }
}

#[allow(unused)]
#[derive(Debug)]
pub enum ExprNode {
    Unary {
        right: ExprNodeRef,
        op_token: TokenRef,
    },
    Binary {
        left: ExprNodeRef,
        right: ExprNodeRef,
        op_token: TokenRef,
    },
    Grouping {
        expr: ExprNodeRef,
        left_paren: TokenRef,
        right_paren: TokenRef,
    },
    Literal {
        lit: Lit,
        token: TokenRef,
    },
    Assignment {
        left: TokenRef,
        right: ExprNodeRef,
        equals: TokenRef,
    },
    Variable {
        token: TokenRef,
    },
    Call {
        expr: ExprNodeRef,
        left_paren: TokenRef,
        args: CallArgs,
        right_paren: TokenRef,
    },
    Get {
        left: ExprNodeRef,
        dot: TokenRef,
        right: TokenRef,
    },
    Set {
        left: ExprNodeRef,
        right: ExprNodeRef,
        equals: TokenRef,
    },
    This {
        token: TokenRef,
    },
    Super {
        super_token: TokenRef,
        dot_token: TokenRef,
        method: TokenRef,
    },
    // Challenge Extension 6.2: Ternary
    Ternary {
        left: ExprNodeRef,
        middle: ExprNodeRef,
        right: ExprNodeRef,
        op_token1: TokenRef,
        op_token2: TokenRef,
    },
    // Array Extension
    ArrayIndex {
        left: ExprNodeRef,
        left_bracket: TokenRef,
        index: ExprNodeRef,
        right_bracket: TokenRef,
    },
    ArraySet {
        left: ExprNodeRef,
        right: ExprNodeRef,
        equals: TokenRef,
    },
    ArrayLiteral {
        left_bracket: TokenRef,
        right_bracket: TokenRef,
        elements: Vec<ExprNodeRef>,
        commas: Vec<TokenRef>,
    },
}

#[allow(unused)]
#[derive(Debug)]
pub struct CallArgs {
    pub call_exprs: Vec<ExprNodeRef>,
    pub commas: Vec<TokenRef>,
}

#[allow(unused)]
impl ExprNode {
    pub fn total_span(&self, tokens: &TokenArena, nodes: &ExprArena) -> Range<u32> {
        Range {
            start: self.left_token(tokens, nodes).bytes_offset.start,
            end: self.right_token(tokens, nodes).bytes_offset.end,
        }
    }

    pub fn left_token<'t>(&self, tokens: &'t TokenArena, nodes: &ExprArena) -> &'t Token {
        match self {
            ExprNode::Unary { op_token, .. } => &tokens[*op_token],
            ExprNode::Binary { left, .. } => nodes[*left].left_token(tokens, nodes),
            ExprNode::Grouping { left_paren, .. } => &tokens[*left_paren],
            ExprNode::Literal { token, .. } => &tokens[*token],
            ExprNode::Ternary { left, .. } => nodes[*left].left_token(tokens, nodes),
            ExprNode::Variable { token } => &tokens[*token],
            ExprNode::Assignment { left, .. } => &tokens[*left],
            ExprNode::Call { left_paren, .. } => &tokens[*left_paren],
            ExprNode::Get { left, .. } => nodes[*left].left_token(tokens, nodes),
            ExprNode::Set { left, .. } => nodes[*left].left_token(tokens, nodes),
            ExprNode::This { token } => &tokens[*token],
            ExprNode::Super {
                super_token: token, ..
            } => &tokens[*token],
            // Array extension
            ExprNode::ArrayIndex { left, .. } => nodes[*left].left_token(tokens, nodes),
            ExprNode::ArraySet { left, .. } => nodes[*left].left_token(tokens, nodes),
            ExprNode::ArrayLiteral { left_bracket, .. } => &tokens[*left_bracket],
        }
    }

    pub fn right_token<'t>(&self, tokens: &'t TokenArena, nodes: &ExprArena) -> &'t Token {
        match self {
            ExprNode::Unary { right, .. } => nodes[*right].right_token(tokens, nodes),
            ExprNode::Binary { right, .. } => nodes[*right].right_token(tokens, nodes),
            ExprNode::Grouping { right_paren, .. } => &tokens[*right_paren],
            ExprNode::Literal { token, .. } => &tokens[*token],
            ExprNode::Ternary { right, .. } => nodes[*right].right_token(tokens, nodes),
            ExprNode::Variable { token } => &tokens[*token],
            ExprNode::Assignment { right, .. } => nodes[*right].right_token(tokens, nodes),
            ExprNode::Call { right_paren, .. } => &tokens[*right_paren],
            ExprNode::Get { right, .. } => &tokens[*right],
            ExprNode::Set { right, .. } => nodes[*right].right_token(tokens, nodes),
            ExprNode::This { token } => &tokens[*token],
            ExprNode::Super {
                super_token: token, ..
            } => &tokens[*token],
            // Array extension
            ExprNode::ArrayIndex { right_bracket, .. } => &tokens[*right_bracket],
            ExprNode::ArraySet { right, .. } => nodes[*right].right_token(tokens, nodes),
            ExprNode::ArrayLiteral { right_bracket, .. } => &tokens[*right_bracket],
        }
    }

    pub fn line(&self, tokens: &TokenArena, nodes: &ExprArena) -> u32 {
        self.left_token(tokens, nodes).starting_line
    }
}

#[allow(unused)]
#[derive(Debug)]
pub(crate) enum StmtNode {
    VarDecl {
        var_token: TokenRef,
        identifier: TokenRef,
        rhs: Option<VarDeclRhs>,
        semicolon_token: TokenRef,
    },
    FunDecl {
        fun_token: TokenRef,
        inner: StmtNodeRef,
    },
    ClassDecl {
        class_token: TokenRef,
        ident: TokenRef,
        left_than: Option<TokenRef>,
        superclass: Option<TokenRef>,
        left_brace: TokenRef,
        funs: Vec<StmtNodeRef>,
        right_brace: TokenRef,
    },
    Function {
        ident: TokenRef,
        left_paren: TokenRef,
        params: Vec<TokenRef>,
        commas: Vec<TokenRef>,
        right_paren: TokenRef,
        block: StmtNodeRef,
    },
    Print {
        expr: ExprNodeRef,
        print_token: TokenRef,
        semicolon_token: TokenRef,
    },
    Expr {
        expr: ExprNodeRef,
        semicolon_token: TokenRef,
    },
    Block {
        left_brace: TokenRef,
        right_brace: TokenRef,
        statements: Vec<StmtNodeRef>,
    },
    If {
        if_token: TokenRef,
        left_paren: TokenRef,
        condition: ExprNodeRef,
        right_paren: TokenRef,
        then_branch: StmtNodeRef,
        else_token: Option<TokenRef>,
        else_branch: Option<StmtNodeRef>,
    },
    While {
        while_token: TokenRef,
        left_paren: TokenRef,
        cond: ExprNodeRef,
        right_paren: TokenRef,
        body: StmtNodeRef,
    },
    For {
        for_token: TokenRef,
        left_paren: TokenRef,
        initializer: ForStmtInitializer,
        condition: Option<ExprNodeRef>,
        condition_semicolon: TokenRef,
        increment: Option<ExprNodeRef>,
        right_paren: TokenRef,
        body: StmtNodeRef,
    },
    Return {
        return_token: TokenRef,
        value: Option<ExprNodeRef>,
        semicolon_token: TokenRef,
    },
}

#[allow(unused)]
impl StmtNode {
    pub fn left_token<'t>(
        &self,
        tokens: &'t TokenArena,
        exprs: &ExprArena,
        _stmts: &StmtArena,
    ) -> &'t Token {
        match self {
            StmtNode::VarDecl { var_token, .. } => &tokens[*var_token],
            StmtNode::FunDecl { fun_token, .. } => &tokens[*fun_token],
            StmtNode::ClassDecl { class_token, .. } => &tokens[*class_token],
            StmtNode::Function { ident, .. } => &tokens[*ident],
            StmtNode::Print { print_token, .. } => &tokens[*print_token],
            StmtNode::Expr { expr, .. } => exprs[*expr].left_token(tokens, exprs),
            StmtNode::Block { left_brace, .. } => &tokens[*left_brace],
            StmtNode::If { if_token, .. } => &tokens[*if_token],
            StmtNode::While { while_token, .. } => &tokens[*while_token],
            StmtNode::For { for_token, .. } => &tokens[*for_token],
            StmtNode::Return { return_token, .. } => &tokens[*return_token],
        }
    }
    #[allow(clippy::only_used_in_recursion)]
    pub fn right_token<'t>(
        &self,
        tokens: &'t TokenArena,
        nodes: &ExprArena,
        stmts: &StmtArena,
    ) -> &'t Token {
        match self {
            StmtNode::VarDecl {
                semicolon_token, ..
            } => &tokens[*semicolon_token],
            StmtNode::FunDecl { inner, .. } => stmts[*inner].right_token(tokens, nodes, stmts),
            StmtNode::ClassDecl { right_brace, .. } => &tokens[*right_brace],
            StmtNode::Function { block, .. } => stmts[*block].right_token(tokens, nodes, stmts),
            StmtNode::Print {
                semicolon_token, ..
            } => &tokens[*semicolon_token],
            StmtNode::Expr {
                semicolon_token, ..
            } => &tokens[*semicolon_token],
            StmtNode::Block { right_brace, .. } => &tokens[*right_brace],
            StmtNode::While { body, .. } => stmts[*body].right_token(tokens, nodes, stmts),
            StmtNode::For { body, .. } => stmts[*body].right_token(tokens, nodes, stmts),
            StmtNode::Return {
                semicolon_token, ..
            } => &tokens[*semicolon_token],
            StmtNode::If {
                then_branch,
                else_branch,
                ..
            } => {
                if let Some(else_branch) = else_branch {
                    stmts[*else_branch].right_token(tokens, nodes, stmts)
                } else {
                    stmts[*then_branch].right_token(tokens, nodes, stmts)
                }
            }
        }
    }
}

#[allow(unused)]
#[derive(Debug)]
pub enum ForStmtInitializer {
    VarDecl(StmtNodeRef),
    ExprStmt(StmtNodeRef),
    Semicolon(TokenRef),
}

#[allow(unused)]
#[derive(Debug)]
pub struct VarDeclRhs {
    pub equals: TokenRef,
    pub expr: ExprNodeRef,
}

pub fn parse(src: &[u8], tokens: &TokenArena) -> Result<ParserOutput, ParseError> {
    let mut state = ParserState::new(src, tokens);
    while !state.is_at_end() {
        match state.declaration() {
            Ok(node) => state.root_nodes.push(node),
            Err(e) => {
                state.errors.push(e);
                state.synchronize();
            }
        }
    }
    if state.errors.is_empty() {
        Ok(state.output())
    } else {
        Err(ParseError {
            expr_nodes_partial: state.expr_nodes,
            stmt_nodes_partial: state.stmt_nodes,
            inner: state.errors,
        })
    }
}

#[allow(unused)]
pub fn pretty_print_expr(src: &[u8], tokens: &TokenArena, nodes: &ExprArena, node: ExprNodeRef) {
    match &nodes[node] {
        ExprNode::Unary { right, op_token } => {
            print!("({} ", tokens[*op_token].get_str(src));
            pretty_print_expr(src, tokens, nodes, *right);
            print!(")");
        }
        ExprNode::Binary {
            left,
            right,
            op_token,
        } => {
            print!("({} ", tokens[*op_token].get_str(src));
            pretty_print_expr(src, tokens, nodes, *left);
            print!(" ");
            pretty_print_expr(src, tokens, nodes, *right);
            print!(")");
        }
        ExprNode::Grouping {
            expr,
            left_paren: _,
            right_paren: _,
        } => {
            print!("(");
            pretty_print_expr(src, tokens, nodes, *expr);
            print!(")");
        }
        ExprNode::Literal { lit, .. } => {
            print!("{lit:?}");
        }
        ExprNode::Ternary {
            left,
            middle,
            right,
            ..
        } => {
            print!("(tern_if ");
            pretty_print_expr(src, tokens, nodes, *left);
            print!(" ");
            pretty_print_expr(src, tokens, nodes, *middle);
            print!(" ");
            pretty_print_expr(src, tokens, nodes, *right);
            print!(")");
        }
        ExprNode::Variable { token } => {
            let tok = &tokens[*token];
            let tok_str = tok.get_str(src);
            print!("{tok_str}");
        }
        ExprNode::Assignment {
            left,
            right,
            equals: _,
        } => {
            print!("(set! {} ", tokens[*left].get_str(src));
            pretty_print_expr(src, tokens, nodes, *right);
            print!(")");
        }
        ExprNode::Call { args, expr, .. } => {
            print!("(");
            pretty_print_expr(src, tokens, nodes, *expr);
            for arg in args.call_exprs.iter() {
                print!(" ");
                pretty_print_expr(src, tokens, nodes, *arg);
            }
            print!(")");
        }
        ExprNode::Get { left, right, .. } => {
            print!("(get ");
            pretty_print_expr(src, tokens, nodes, *left);
            print!(" {})", tokens[*right].get_str(src));
        }
        ExprNode::Set { left, right, .. } => {
            let ExprNode::Get {
                left, right: field, ..
            } = &nodes[*left]
            else {
                unreachable!();
            };
            print!("(set! ");
            pretty_print_expr(src, tokens, nodes, *left);
            print!(" {} ", tokens[*field].get_str(src));
            pretty_print_expr(src, tokens, nodes, *right);
            print!(")");
        }
        ExprNode::This { .. } => print!("(this)"),
        ExprNode::Super { method, .. } => print!("(super {})", tokens[*method].get_str(src)),
        // Array extentsion
        ExprNode::ArrayIndex { left, index, .. } => {
            print!("(get_index ");
            pretty_print_expr(src, tokens, nodes, *left);
            print!(" ");
            pretty_print_expr(src, tokens, nodes, *index);
            print!(")");
        }
        ExprNode::ArraySet { left, right, .. } => {
            let ExprNode::ArrayIndex { left, index, .. } = &nodes[*left] else {
                unreachable!();
            };
            print!("(set_index! ");
            pretty_print_expr(src, tokens, nodes, *left);
            print!(" ");
            pretty_print_expr(src, tokens, nodes, *index);
            print!(" ");
            pretty_print_expr(src, tokens, nodes, *right);
            print!(")");
        }
        ExprNode::ArrayLiteral {
            elements,
            ..
        } => {
            print!("(make_array");
            for elem in elements {
                print!(" ");
                pretty_print_expr(src, tokens, nodes, *elem);
            }
            print!(")");
        },
    }
}

#[allow(unused)]
pub fn pretty_print(
    src: &[u8],
    tokens: &TokenArena,
    exprs: &ExprArena,
    stmts: &StmtArena,
    root_nodes: &[StmtNodeRef],
    scope_level: usize,
) {
    fn print_scope(scope_level: usize) {
        for _ in 0..scope_level {
            print!("    ");
        }
    }
    fn pretty_print_inner_stmt(
        src: &[u8],
        tokens: &TokenArena,
        exprs: &ExprArena,
        stmts: &StmtArena,
        node: StmtNodeRef,
        scope_level: usize,
    ) {
        match &stmts[node] {
            StmtNode::VarDecl {
                var_token,
                identifier,
                rhs,
                semicolon_token,
            } => match rhs {
                Some(VarDeclRhs { expr, .. }) => {
                    print!("(var {} ", tokens[*identifier].get_str(src));
                    pretty_print_expr(src, tokens, exprs, *expr);
                    print!(")");
                }
                None => {
                    print!("(var {})", tokens[*identifier].get_str(src));
                }
            },
            StmtNode::Print {
                expr,
                print_token,
                semicolon_token,
            } => {
                print!("(print ");
                pretty_print_expr(src, tokens, exprs, *expr);
                print!(")");
            }
            StmtNode::Expr {
                expr,
                semicolon_token,
            } => {
                print!("(expr ");
                pretty_print_expr(src, tokens, exprs, *expr);
                print!(")");
            }
            StmtNode::Block {
                left_brace,
                right_brace,
                statements,
            } => {
                println!("[block");
                pretty_print(src, tokens, exprs, stmts, statements, scope_level + 1);
                print_scope(scope_level);
                print!("]");
            }
            StmtNode::While { cond, body, .. } => {
                print!("(while ");
                pretty_print_expr(src, tokens, exprs, *cond);
                print!(" ");
                pretty_print_inner_stmt(src, tokens, exprs, stmts, *body, scope_level);
                print!(")");
            }
            StmtNode::For {
                initializer,
                condition,
                increment,
                body,
                ..
            } => {
                print!("(for ");
                match initializer {
                    ForStmtInitializer::VarDecl(stmt) | ForStmtInitializer::ExprStmt(stmt) => {
                        pretty_print_inner_stmt(src, tokens, exprs, stmts, *stmt, scope_level)
                    }
                    ForStmtInitializer::Semicolon(_) => print!("(nil)"),
                }
                print!(" ");
                match condition {
                    Some(expr) => pretty_print_expr(src, tokens, exprs, *expr),
                    None => print!("(nil)"),
                }
                print!(" ");
                match increment {
                    Some(expr) => pretty_print_expr(src, tokens, exprs, *expr),
                    None => print!("(nil)"),
                }
                print!(" ");
                pretty_print_inner_stmt(src, tokens, exprs, stmts, *body, scope_level + 1);
                print!(")");
            }
            StmtNode::If {
                condition,
                then_branch,
                else_branch,
                ..
            } => {
                print!("(if ");
                pretty_print_expr(src, tokens, exprs, *condition);
                print!(" ");
                pretty_print_inner_stmt(src, tokens, exprs, stmts, *then_branch, scope_level);
                if let Some(else_branch) = else_branch {
                    print!(" ");
                    pretty_print_inner_stmt(src, tokens, exprs, stmts, *else_branch, scope_level);
                }
                print!(")");
            }
            StmtNode::FunDecl { inner, .. } => {
                pretty_print_inner_stmt(src, tokens, exprs, stmts, *inner, scope_level);
            }
            StmtNode::Return { value, .. } => {
                print!("(return ");
                if let Some(value) = value {
                    pretty_print_expr(src, tokens, exprs, *value);
                }
                print!(")");
            }
            StmtNode::ClassDecl {
                ident,
                funs,
                superclass,
                ..
            } => {
                print!("(class ({}", tokens[*ident].get_str(src));
                if let Some(superclass) = superclass {
                    println!(" < {})", tokens[*superclass].get_str(src));
                } else {
                    println!(")");
                }
                let scope_level = scope_level + 1;
                for fun in funs {
                    print_scope(scope_level);
                    pretty_print_inner_stmt(src, tokens, exprs, stmts, *fun, scope_level);
                }
                print_scope(scope_level - 1);
                print!(")");
            }
            StmtNode::Function {
                ident,
                left_paren,
                params,
                commas,
                right_paren,
                block,
            } => {
                print!("(defun ({}", tokens[*ident].get_str(src));
                for param in params.iter() {
                    print!(" {}", tokens[*param].get_str(src));
                }
                print!(") ");
                pretty_print_inner_stmt(src, tokens, exprs, stmts, *block, scope_level);
                print!(")");
            }
        }
    }
    for node in root_nodes.iter() {
        print_scope(scope_level);
        pretty_print_inner_stmt(src, tokens, exprs, stmts, *node, scope_level);
        println!();
    }
}

#[derive(Debug, Clone)]
pub enum Lit {
    Nil,
    Bool(bool),
    // TODO:? use a number thingy here
    Num(f64),
    String(String),
}

#[allow(unused)]
pub struct ParseError {
    pub expr_nodes_partial: ExprArena,
    pub stmt_nodes_partial: StmtArena,
    inner: Vec<ParseErrInner>,
}

impl ParseError {
    #[allow(unused)]
    pub fn messages<'src>(&self, src: &'src [u8], tokens: &TokenArena) -> Vec<Message<'src>> {
        pub fn find_line_start(src: &[u8], initial_pos: u32) -> u32 {
            let mut pos = initial_pos;
            while pos > 0 && src[usize::try_from(pos).unwrap()] != b'\n' {
                pos -= 1;
            }
            pos
        }
        let mut messages = Vec::new();
        for err in &self.inner {
            let message = match err {
                ParseErrInner::ExpectedExpressionEOF => {
                    // Location will always be at EOF
                    let last_token = tokens.last().unwrap();
                    let start = find_line_start(src, last_token.bytes_offset.end - 1)
                        .try_into()
                        .unwrap();
                    debug_assert!(std::str::from_utf8(&src[start..]).is_ok());
                    let src_str = unsafe { std::str::from_utf8_unchecked(&src[start..]) };
                    let end_internal_offset =
                        usize::try_from(last_token.bytes_offset.end).unwrap() - start;
                    Level::Error
                        .title("Expected expression, found EOF")
                        .snippet(
                            Snippet::source(src_str)
                                .line_start(last_token.starting_line.try_into().unwrap())
                                .annotation(
                                    Level::Error
                                        .span(Range {
                                            start: end_internal_offset,
                                            end: end_internal_offset,
                                        })
                                        .label("expected expression"),
                                ),
                        )
                }
                ParseErrInner::ExpectedParen(_) => {
                    //     #[error("Expected ')' after expression node #{0}")]
                    Level::Error.title("expected paren")
                }
                ParseErrInner::UnhandledToken(token) => {
                    //     #[error("Unhandled token #{0}")]
                    println!(
                        "{} {}",
                        tokens[*token].starting_line,
                        tokens[*token].get_str(src)
                    );
                    Level::Error.title("unhandled token")
                }
                ParseErrInner::ExpectedColon { left, middle } => {
                    Level::Error.title("expected colon")
                }
                ParseErrInner::EvalStmtMissingSemicolon(_) => {
                    Level::Error.title("expected semicolon")
                }
                ParseErrInner::TempErr(st) => Level::Error.title(st),
            };
            messages.push(message);
        }
        messages
    }
    pub fn is_interpreter_mode(&mut self) -> Option<(ExprNodeRef, ExprArena)> {
        if self.inner.len() == 1 {
            if let ParseErrInner::EvalStmtMissingSemicolon(expr) = self.inner[0] {
                Some((expr, std::mem::take(&mut self.expr_nodes_partial)))
            } else {
                None
            }
        } else {
            None
        }
    }
}

#[derive(Debug)]
pub enum ParseErrInner {
    ExpectedExpressionEOF,
    #[allow(unused)]
    ExpectedParen(ExprNodeRef),
    ExpectedColon {
        left: ExprNodeRef,
        middle: ExprNodeRef,
    },
    UnhandledToken(TokenRef),
    EvalStmtMissingSemicolon(ExprNodeRef),
    TempErr(&'static str),
}
