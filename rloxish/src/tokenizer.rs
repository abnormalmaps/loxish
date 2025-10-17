use std::ops::Range;
use std::str::CharIndices;

use annotate_snippets::{Level, Message, Snippet};

use crate::index_arena::IndexArena;
use crate::make_u32_index_type;

/// Like [std::iter::Peekable], but able to peek 2 items forward.
pub struct Peekable2<I: Iterator> {
    iter: I,
    v1: Option<Option<I::Item>>,
    v2: Option<Option<I::Item>>,
}

impl<I: Iterator> Peekable2<I> {
    pub fn new(iter: I) -> Self {
        Self {
            iter,
            v1: None,
            v2: None,
        }
    }

    pub fn peek(&mut self) -> Option<&I::Item> {
        if self.v1.is_none() {
            self.v1 = Some(self.iter.next())
        }
        self.v1.as_ref().unwrap().as_ref()
    }

    pub fn peek2(&mut self) -> Option<&I::Item> {
        if self.v1.is_none() {
            let next = self.iter.next();
            if next.is_none() {
                self.v2 = Some(None);
            }
            self.v1 = Some(self.iter.next());
        }
        if self.v2.is_none() {
            self.v2 = Some(self.iter.next());
        }

        self.v2.as_ref().unwrap().as_ref()
    }

    pub fn next_if(&mut self, f: impl FnOnce(&<I as Iterator>::Item) -> bool) -> Option<I::Item> {
        if let Some(value) = self.peek() {
            if f(value) { self.next() } else { None }
        } else {
            None
        }
    }
}

impl<I: Iterator> Iterator for Peekable2<I> {
    type Item = I::Item;

    fn next(&mut self) -> Option<Self::Item> {
        debug_assert!(self.v2.is_none() || self.v1.is_some());
        if let Some(value) = self.v1.take() {
            self.v1 = self.v2.take();
            value
        } else {
            self.iter.next()
        }
    }
}

#[derive(Debug)]
pub struct Token {
    // location of the lexeme within the source, bytes-wise
    pub bytes_offset: Range<u32>,
    pub starting_line: u32,

    // Type of the token along with its reasonable interpretation of the value
    pub token_type: TokenType,
}

fn conv_boff(inp: Range<u32>) -> Range<usize> {
    Range {
        start: inp.start.try_into().unwrap(),
        end: inp.end.try_into().unwrap(),
    }
}

impl Token {
    pub fn get_str<'src>(&self, src: &'src [u8]) -> &'src str {
        let bytes_offset = conv_boff(self.bytes_offset.clone());
        debug_assert!(std::str::from_utf8(&src[bytes_offset.clone()]).is_ok());
        unsafe { std::str::from_utf8_unchecked(&src[bytes_offset.clone()]) }
    }
    pub fn get_str_for_str<'src>(&self, src: &'src [u8]) -> &'src str {
        let str_offset = Range {
            start: (self.bytes_offset.start + 1).try_into().unwrap(),
            end: (self.bytes_offset.end - 1).try_into().unwrap(),
        };
        debug_assert!(std::str::from_utf8(&src[str_offset.clone()]).is_ok());
        unsafe { std::str::from_utf8_unchecked(&src[str_offset.clone()]) }
    }
}

make_u32_index_type!(TokenRef);
pub type TokenArena = IndexArena<TokenRef, Token>;

#[rustfmt::skip]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TokenType {
    // Single-character tokens.
    LeftParen, RightParen, LeftBrace, RightBrace,
    Comma, Dot, Minus, Plus, Semicolon, Slash, Star,

    // One or two character tokens.
    Bang, BangEqual,
    Equal, EqualEqual,
    Greater, GreaterEqual,
    Less, LessEqual,

    // Literals.
    Identifier,
    // A number is a set of bytes, of course, since we don't want to check if it would fit into the
    // variable size until (parse or execution?) time
    Number,
    String,

    // Keywords.
    And, Class, Else, False, Fun, For, If, Nil, Or,
    Print, Return, Super, This, True, Var, While,

    // Challenge Extensions:
    // 6.2: Ternary ?:
    Question, Colon,

    // List Extension
    LeftSquareBracket, RightSquareBracket,
}

struct LexerState<'source> {
    #[allow(unused)]
    source: &'source [u8],
    char_iter: Peekable2<CharIndices<'source>>,
    line: u32,
    tokens: TokenArena,
}

impl<'src> LexerState<'src> {
    fn new(src: &'src [u8]) -> Result<Self, TokenizerErrorInner> {
        let src_str = std::str::from_utf8(src)?;
        let char_iter = Peekable2::new(src_str.char_indices());
        Ok(Self {
            source: src,
            char_iter,
            line: 0,
            tokens: TokenArena::new(),
        })
    }
}

// TODO: maybe this should be some type of arena?
// TODO?? Maybe there's some kind of fun jump threading thing to be done here,
pub fn tokenize(src: &[u8]) -> Result<TokenArena, TokenizerError> {
    let mut state = LexerState::new(src).map_err(|e| TokenizerError {
        tokens_partial: TokenArena::new(),
        inner: e,
    })?;
    let res = tokenize_inner(&mut state, src);
    match res {
        Ok(()) => Ok(state.tokens),
        Err(e) => Err(TokenizerError {
            tokens_partial: state.tokens,
            inner: e,
        }),
    }
}

fn tokenize_inner(state: &mut LexerState, src: &[u8]) -> Result<(), TokenizerErrorInner> {
    /// Tokenizes a single byte char.
    fn single_char(state: &mut LexerState<'_>, tt: TokenType, pos: u32) {
        let line = state.line;
        state
            .tokens
            .push(Token {
                bytes_offset: pos..(pos + 1),
                token_type: tt,
                starting_line: line,
            })
            .expect("TODO: tokens > 2^32 handling");
    }
    /// Tokenizes a single byte char.
    fn double_char_if_match(
        state: &mut LexerState<'_>,
        to_match: char,
        matches_tt: TokenType,
        non_match_tt: TokenType,
        pos: u32,
    ) {
        let line = state.line;
        if let Some((sc_pos, _)) = state.char_iter.next_if(|(_, c)| *c == to_match) {
            let boff = pos..(sc_pos + to_match.len_utf8())
                .try_into()
                .expect("TODO: file > 2^32 handling");
            state
                .tokens
                .push(Token {
                    bytes_offset: boff.clone(),
                    token_type: matches_tt,
                    starting_line: line,
                })
                .expect("TODO: tokens > 2^32 handling");
        } else {
            state
                .tokens
                .push(Token {
                    bytes_offset: pos..(pos + 1),
                    token_type: non_match_tt,
                    starting_line: line,
                })
                .expect("TODO: tokens > 2^32 handling");
        }
    }
    'lexer_loop: while let Some((initial_index, curr_char)) = state.char_iter.next() {
        let initial_index: u32 = initial_index.try_into().expect("TODO: file > 2^32");
        match curr_char {
            '?' => single_char(state, TokenType::Question, initial_index),
            ':' => single_char(state, TokenType::Colon, initial_index),
            '[' => single_char(state, TokenType::LeftSquareBracket, initial_index),
            ']' => single_char(state, TokenType::RightSquareBracket, initial_index),

            '(' => single_char(state, TokenType::LeftParen, initial_index),
            ')' => single_char(state, TokenType::RightParen, initial_index),
            '{' => single_char(state, TokenType::LeftBrace, initial_index),
            '}' => single_char(state, TokenType::RightBrace, initial_index),
            ',' => single_char(state, TokenType::Comma, initial_index),
            '.' => single_char(state, TokenType::Dot, initial_index),
            '-' => single_char(state, TokenType::Minus, initial_index),
            '+' => single_char(state, TokenType::Plus, initial_index),
            ';' => single_char(state, TokenType::Semicolon, initial_index),
            '*' => single_char(state, TokenType::Star, initial_index),
            '\n' => state.line += 1,
            '!' => double_char_if_match(
                state,
                '=',
                TokenType::BangEqual,
                TokenType::Bang,
                initial_index,
            ),
            '=' => double_char_if_match(
                state,
                '=',
                TokenType::EqualEqual,
                TokenType::Equal,
                initial_index,
            ),
            '<' => double_char_if_match(
                state,
                '=',
                TokenType::LessEqual,
                TokenType::Less,
                initial_index,
            ),
            '>' => double_char_if_match(
                state,
                '=',
                TokenType::GreaterEqual,
                TokenType::Greater,
                initial_index,
            ),
            '"' => {
                let initial_line = state.line;
                while let Some((index, curr_char)) = state.char_iter.next() {
                    if curr_char == '"' {
                        let boff = initial_index
                            ..(index + curr_char.len_utf8())
                                .try_into()
                                .expect("TODO: file > 2^32");
                        state
                            .tokens
                            .push(Token {
                                bytes_offset: boff.clone(),
                                starting_line: initial_line,
                                token_type: TokenType::String,
                            })
                            .expect("TODO: tokens > 2^32 handling");
                        continue 'lexer_loop;
                    } else if curr_char == '\\' {
                        let Some(_) = state.char_iter.next() else {
                            // Break out of the inner loop
                            break;
                        };
                    } else if curr_char == '\n' {
                        state.line += 1;
                    }
                }
                return Err(TokenizerErrorInner::UnpairedQuote {
                    initial_quote_pos: initial_index,
                    initial_quote_line: initial_line,
                });
            }
            '/' => {
                if state.char_iter.next_if(|(_, c)| *c == '/').is_some() {
                    while state.char_iter.next_if(|(_, c)| *c != '\n').is_some() {}
                } else {
                    single_char(state, TokenType::Slash, initial_index);
                }
            }
            '0'..='9' => {
                let mut last_index = initial_index.try_into().unwrap();
                while let Some((idx, _)) = state.char_iter.next_if(|(_, c)| c.is_ascii_digit()) {
                    last_index = idx;
                }
                if let (Some((idx, dot)), Some((_, digit))) = (
                    state.char_iter.peek().cloned(),
                    state.char_iter.peek2().cloned(),
                ) && dot == '.'
                    && digit.is_ascii_digit()
                {
                    // Discard dot
                    state.char_iter.next();
                    while let Some((idx, _)) = state.char_iter.next_if(|(_, c)| c.is_ascii_digit())
                    {
                        last_index = idx;
                    }
                    println!("{idx}, {last_index}");
                }
                let boff = initial_index..(last_index + 1).try_into().expect("TODO: file > 2^32");
                state
                    .tokens
                    .push(Token {
                        bytes_offset: boff.clone(),
                        starting_line: state.line,
                        token_type: TokenType::Number,
                    })
                    .expect("TODO: tokens > 2^32 handling");
            }
            _ => {
                // Check if it might be an identifier
                if curr_char.is_whitespace() {
                    // Skip
                } else if unicode_ident::is_xid_start(curr_char) || curr_char == '_' {
                    let mut last_index = initial_index.try_into().unwrap();
                    let mut last_char = curr_char;
                    while let Some((_, next_char)) = state.char_iter.peek() {
                        if !unicode_ident::is_xid_continue(*next_char) {
                            break;
                        }
                        (last_index, last_char) = state.char_iter.next().unwrap();
                    }
                    let boff = initial_index
                        ..(last_index + last_char.len_utf8())
                            .try_into()
                            .expect("TODO: file > 2^32");
                    state
                        .tokens
                        .push(Token {
                            bytes_offset: boff.clone(),
                            token_type: is_keyword_or_ident(&src[conv_boff(boff)]),
                            starting_line: state.line,
                        })
                        .expect("TODO: tokens > 2^32 handling");
                } else {
                    // Not an identifier, bail (but later)
                    return Err(TokenizerErrorInner::UnexpectedCharacter {
                        pos: initial_index,
                        line: state.line,
                    });
                }
            }
        }
    }
    Ok(())
}

#[inline]
fn is_keyword_or_ident(lexeme: &[u8]) -> TokenType {
    match lexeme[0] {
        b'a' => is_remaining_keyword_or_ident(&lexeme[1..], b"nd", TokenType::And),
        b'c' => is_remaining_keyword_or_ident(&lexeme[1..], b"lass", TokenType::Class),
        b'e' => is_remaining_keyword_or_ident(&lexeme[1..], b"lse", TokenType::Else),
        b'f' => {
            if lexeme.len() < 2 {
                TokenType::Identifier
            } else {
                match lexeme[1] {
                    b'a' => is_remaining_keyword_or_ident(&lexeme[2..], b"lse", TokenType::False),
                    b'o' => is_remaining_keyword_or_ident(&lexeme[2..], b"r", TokenType::For),
                    b'u' => is_remaining_keyword_or_ident(&lexeme[2..], b"n", TokenType::Fun),
                    _ => TokenType::Identifier,
                }
            }
        }
        b'i' => is_remaining_keyword_or_ident(&lexeme[1..], b"f", TokenType::If),
        b'n' => is_remaining_keyword_or_ident(&lexeme[1..], b"il", TokenType::Nil),
        b'o' => is_remaining_keyword_or_ident(&lexeme[1..], b"r", TokenType::Or),
        b'p' => is_remaining_keyword_or_ident(&lexeme[1..], b"rint", TokenType::Print),
        b'r' => is_remaining_keyword_or_ident(&lexeme[1..], b"eturn", TokenType::Return),
        b's' => is_remaining_keyword_or_ident(&lexeme[1..], b"uper", TokenType::Super),
        b't' => {
            if lexeme.len() < 2 {
                TokenType::Identifier
            } else {
                match lexeme[1] {
                    b'h' => is_remaining_keyword_or_ident(&lexeme[2..], b"is", TokenType::This),
                    b'r' => is_remaining_keyword_or_ident(&lexeme[2..], b"ue", TokenType::True),
                    _ => TokenType::Identifier,
                }
            }
        }
        b'v' => is_remaining_keyword_or_ident(&lexeme[1..], b"ar", TokenType::Var),
        b'w' => is_remaining_keyword_or_ident(&lexeme[1..], b"hile", TokenType::While),
        _ => TokenType::Identifier,
    }
}

#[inline]
fn is_remaining_keyword_or_ident(
    remaining_lexeme: &[u8],
    remaining_keyword: &[u8],
    tt: TokenType,
) -> TokenType {
    if remaining_lexeme == remaining_keyword {
        tt
    } else {
        TokenType::Identifier
    }
}

#[derive(Debug)]
pub struct TokenizerError {
    #[allow(unused)]
    pub tokens_partial: TokenArena,
    inner: TokenizerErrorInner,
}

impl<'src> TokenizerError {
    pub fn message(&self, src: &'src [u8]) -> Message<'src> {
        pub fn find_line_start(src: &[u8], initial_pos: u32) -> u32 {
            let mut pos = initial_pos;
            while pos > 0 && src[usize::try_from(pos).unwrap()] != b'\n' {
                pos -= 1;
            }
            pos
        }
        match self.inner {
            TokenizerErrorInner::Utf8DecodeError { .. } => {
                Level::Error.title("stream is not valid UTF-8")
            }
            TokenizerErrorInner::UnpairedQuote {
                initial_quote_pos,
                initial_quote_line,
            } => {
                let start = find_line_start(src, initial_quote_pos).try_into().unwrap();
                let quote_offset = usize::try_from(initial_quote_pos).unwrap() - start;
                debug_assert!(std::str::from_utf8(&src[start..]).is_ok());
                let src_str = unsafe { std::str::from_utf8_unchecked(&src[start..]) };
                Level::Error
                    .title("unterminated double quote string")
                    .snippet(
                        Snippet::source(src_str)
                            .line_start(initial_quote_line.try_into().unwrap())
                            .annotation(Level::Error.span(quote_offset..quote_offset + 1)),
                    )
            }
            TokenizerErrorInner::UnexpectedCharacter { pos, line } => {
                let start = find_line_start(src, pos).try_into().unwrap();
                let pos_offset = usize::try_from(pos).unwrap() - start;
                debug_assert!(std::str::from_utf8(&src[start..]).is_ok());
                let src_str = unsafe { std::str::from_utf8_unchecked(&src[start..]) };
                Level::Error.title("unexpected character").snippet(
                    Snippet::source(src_str)
                        .line_start(line.try_into().unwrap())
                        .annotation(Level::Error.span(pos_offset..pos_offset + 1)),
                )
            }
        }
    }
}

#[derive(Debug)]
pub enum TokenizerErrorInner {
    Utf8DecodeError {
        _e: std::str::Utf8Error,
    },
    UnpairedQuote {
        initial_quote_pos: u32,
        initial_quote_line: u32,
    },
    UnexpectedCharacter {
        pos: u32,
        line: u32,
    },
}

impl From<std::str::Utf8Error> for TokenizerErrorInner {
    fn from(value: std::str::Utf8Error) -> Self {
        TokenizerErrorInner::Utf8DecodeError { _e: value }
    }
}
