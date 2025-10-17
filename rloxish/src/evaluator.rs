use annotate_snippets::Renderer;

use crate::bytecode::Environment;
use crate::parser;
use crate::parser::StmtArena;
use crate::tokenizer;
use crate::tokenizer::Token;

pub struct OpaqueEnvironment {
    srcs: Vec<Vec<u8>>,
    tokens: Vec<Vec<Token>>,
    inner: Option<Environment>
}

impl OpaqueEnvironment {
    pub fn new() -> Self {
        Self {
            srcs: Vec::new(),
            tokens: Vec::new(),
            inner: None,
        }
    }
}

pub fn eval(env: &mut OpaqueEnvironment, src: Vec<u8>, interpreter_mode: bool) {
    env.srcs.push(src);
    let src = env.srcs.last().unwrap();
    let tokens = match tokenizer::tokenize(src) {
        Ok(tokens) => tokens,
        Err(e) => {
            let message = e.message(src);
            let renderer = Renderer::styled();
            anstream::println!("{}", renderer.render(message));
            env.srcs.pop();
            return;
        }
    };

    let parsed = parser::parse(src, &tokens);
    let mut interpreter_expr_only = None;
    let parser::ParserOutput {
        exprs,
        statements: stmts,
        root_statements,
    } = match parsed {
        Ok(parsed) => parsed,
        Err(mut e) => 'err: {
            if interpreter_mode
                && let Some((root_expr, exprs)) = e.is_interpreter_mode() {
                    interpreter_expr_only = Some(root_expr);
                    break 'err parser::ParserOutput {
                        exprs,
                        statements: StmtArena::new(),
                        root_statements: vec![],
                    };
                }
            let messages = e.messages(src, &tokens);
            let renderer = Renderer::styled();
            for message in messages {
                anstream::println!("{}", renderer.render(message));
            }
            env.srcs.pop();
            env.tokens.pop();
            return;
        }
    };

    if let Some(expr) = interpreter_expr_only {
        #[cfg(feature="disassemble-log")]
        parser::pretty_print_expr(src, &tokens, &exprs, expr);
        let chunk = crate::bytecode::compile_expr(src, &tokens, &exprs, expr).unwrap();
        match env.inner.as_mut() {
            Some(vm) => vm.new_chunk(chunk),
            None => env.inner = Some(Environment::new(chunk)),
        }
        env.inner.as_mut().unwrap().interpret().unwrap();
    } else {
        #[cfg(feature="disassemble-log")]
        parser::pretty_print(src, &tokens, &exprs, &stmts, &root_statements, 0);
        let chunk =
            crate::bytecode::compile(src, &tokens, &exprs, &stmts, &root_statements)
                .unwrap();
        #[cfg(feature="disassemble-log")]
        chunk.disassemble(&mut std::io::stderr());
        match env.inner.as_mut() {
            Some(vm) => vm.new_chunk(chunk),
            None => env.inner = Some(Environment::new(chunk)),
        }
        match env.inner.as_mut().unwrap().interpret() {
            Ok(_) => {},
            Err(e) => {
                todo!("properly error: {:?}", e);
            },
        };
    }
}
