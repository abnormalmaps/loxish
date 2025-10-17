use std::io::Write;

use evaluator::OpaqueEnvironment;

mod bytecode;
mod evaluator;
mod index_arena;
// mod interpreter;
mod parser;
mod tokenizer;

fn main() {
    if let Some(file) = std::env::args().nth(1) {
        let mut env = OpaqueEnvironment::new();
        let src = std::fs::read(file).unwrap();
        evaluator::eval(&mut env, src, false);
    } else {
        let mut env = OpaqueEnvironment::new();
        // Lazy repl
        loop {
            print!("> ");
            let _ = std::io::stdout().lock().flush();
            let mut buf = String::new();
            match std::io::stdin().read_line(&mut buf) {
                Ok(_) => {}
                Err(e) => {
                    println!("io error: {e}");
                    return;
                }
            };
            if buf.is_empty() {
                continue;
            }
            let src = buf.into_bytes();
            evaluator::eval(&mut env, src, true);
        }
    };
}
