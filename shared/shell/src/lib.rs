// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Udin OS Contributors

#![no_std]

extern crate alloc;

use alloc::string::{String, ToString};
use alloc::vec::Vec;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    Help,
    Clear,
    Memory,
    Uptime,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParseError {
    UnknownCommand,
    UnexpectedArguments,
    UnclosedSingleQuote,
    UnclosedDoubleQuote,
    TrailingEscape,
    EmptyPipelineSegment,
    MissingRedirectTarget,
    DuplicateRedirect,
    BackgroundNotFinal,
    TooManyPipelineStages,
}

pub fn parse_command(input: &str) -> Result<Option<Command>, ParseError> {
    let mut words = input.split_ascii_whitespace();
    let Some(name) = words.next() else {
        return Ok(None);
    };
    let command = match name {
        "help" => Command::Help,
        "clear" => Command::Clear,
        "mem" => Command::Memory,
        "uptime" => Command::Uptime,
        _ => return Err(ParseError::UnknownCommand),
    };
    if words.next().is_some() {
        return Err(ParseError::UnexpectedArguments);
    }
    Ok(Some(command))
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SimpleCommand {
    pub arguments: Vec<String>,
    pub input: Option<String>,
    pub output: Option<(String, OutputRedirect)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutputRedirect {
    Truncate,
    Append,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Pipeline {
    pub commands: Vec<SimpleCommand>,
    pub background: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Token {
    Word(String),
    Pipe,
    Input,
    Output(OutputRedirect),
    Background,
}

pub fn parse_line(
    input: &str,
    last_status: i32,
    mut environment: impl FnMut(&str) -> Option<String>,
) -> Result<Option<Pipeline>, ParseError> {
    let tokens = tokenize(input, last_status, &mut environment)?;
    if tokens.is_empty() {
        return Ok(None);
    }

    let mut pipeline = Pipeline::default();
    let mut command = SimpleCommand::default();
    let mut tokens = tokens.into_iter().peekable();
    let mut saw_background = false;
    while let Some(token) = tokens.next() {
        match token {
            Token::Word(word) => command.arguments.push(word),
            Token::Input | Token::Output(_) => {
                let redirect = match token {
                    Token::Input => None,
                    Token::Output(kind) => Some(kind),
                    _ => unreachable!(),
                };
                let Some(Token::Word(path)) = tokens.next() else {
                    return Err(ParseError::MissingRedirectTarget);
                };
                if let Some(kind) = redirect {
                    if command.output.replace((path, kind)).is_some() {
                        return Err(ParseError::DuplicateRedirect);
                    }
                } else if command.input.replace(path).is_some() {
                    return Err(ParseError::DuplicateRedirect);
                }
            }
            Token::Pipe => {
                if command.arguments.is_empty() {
                    return Err(ParseError::EmptyPipelineSegment);
                }
                pipeline.commands.push(command);
                command = SimpleCommand::default();
                if pipeline.commands.len() >= 8 {
                    return Err(ParseError::TooManyPipelineStages);
                }
            }
            Token::Background => {
                if tokens.peek().is_some() {
                    return Err(ParseError::BackgroundNotFinal);
                }
                saw_background = true;
            }
        }
    }
    if command.arguments.is_empty() {
        return Err(ParseError::EmptyPipelineSegment);
    }
    pipeline.commands.push(command);
    pipeline.background = saw_background;
    Ok(Some(pipeline))
}

impl SimpleCommand {
    pub fn output_path(&self) -> Option<(&str, OutputRedirect)> {
        self.output
            .as_ref()
            .map(|(path, mode)| (path.as_str(), *mode))
    }
}

fn tokenize(
    input: &str,
    last_status: i32,
    environment: &mut impl FnMut(&str) -> Option<String>,
) -> Result<Vec<Token>, ParseError> {
    let mut tokens = Vec::new();
    let mut word = String::new();
    let mut word_started = false;
    let mut chars = input.chars().peekable();
    while let Some(character) = chars.next() {
        match character {
            '\'' => {
                word_started = true;
                let mut closed = false;
                for quoted in chars.by_ref() {
                    if quoted == '\'' {
                        closed = true;
                        break;
                    }
                    word.push(quoted);
                }
                if !closed {
                    return Err(ParseError::UnclosedSingleQuote);
                }
            }
            '"' => {
                word_started = true;
                let mut closed = false;
                while let Some(quoted) = chars.next() {
                    match quoted {
                        '"' => {
                            closed = true;
                            break;
                        }
                        '\\' if matches!(chars.peek(), Some('"') | Some('\\')) => {
                            if let Some(escaped) = chars.next() {
                                word.push(escaped);
                            }
                        }
                        '$' => expand_variable(&mut chars, last_status, environment, &mut word),
                        _ => word.push(quoted),
                    }
                }
                if !closed {
                    return Err(ParseError::UnclosedDoubleQuote);
                }
            }
            '\\' => {
                let Some(escaped) = chars.next() else {
                    return Err(ParseError::TrailingEscape);
                };
                word_started = true;
                word.push(escaped);
            }
            '$' => {
                word_started = true;
                expand_variable(&mut chars, last_status, environment, &mut word);
            }
            ' ' | '\t' | '\n' => {
                flush_word(&mut tokens, &mut word, &mut word_started);
            }
            '|' | '<' | '>' | '&' => {
                flush_word(&mut tokens, &mut word, &mut word_started);
                match character {
                    '|' => tokens.push(Token::Pipe),
                    '<' => tokens.push(Token::Input),
                    '>' if chars.peek() == Some(&'>') => {
                        chars.next();
                        tokens.push(Token::Output(OutputRedirect::Append));
                    }
                    '>' => tokens.push(Token::Output(OutputRedirect::Truncate)),
                    '&' => tokens.push(Token::Background),
                    _ => unreachable!(),
                }
            }
            _ => {
                word_started = true;
                word.push(character);
            }
        }
    }
    flush_word(&mut tokens, &mut word, &mut word_started);
    Ok(tokens)
}

fn flush_word(tokens: &mut Vec<Token>, word: &mut String, started: &mut bool) {
    if *started {
        tokens.push(Token::Word(core::mem::take(word)));
        *started = false;
    }
}

fn expand_variable(
    chars: &mut core::iter::Peekable<core::str::Chars<'_>>,
    last_status: i32,
    environment: &mut impl FnMut(&str) -> Option<String>,
    output: &mut String,
) {
    if chars.peek() == Some(&'?') {
        chars.next();
        output.push_str(&last_status.to_string());
        return;
    }
    let mut name = String::new();
    while chars
        .peek()
        .is_some_and(|character| character.is_ascii_alphanumeric() || *character == '_')
    {
        if let Some(character) = chars.next() {
            name.push(character);
        }
    }
    if name.is_empty() {
        output.push('$');
    } else if let Some(value) = environment(&name) {
        output.push_str(&value);
    }
}

#[cfg(test)]
mod tests {
    use super::{parse_command, parse_line, Command, OutputRedirect, ParseError};

    #[test]
    fn parses_builtins_with_optional_surrounding_whitespace() {
        assert_eq!(parse_command("help"), Ok(Some(Command::Help)));
        assert_eq!(parse_command("  clear\t"), Ok(Some(Command::Clear)));
        assert_eq!(parse_command("mem"), Ok(Some(Command::Memory)));
        assert_eq!(parse_command("uptime"), Ok(Some(Command::Uptime)));
    }

    #[test]
    fn treats_blank_input_as_no_command() {
        assert_eq!(parse_command(" \t "), Ok(None));
    }

    #[test]
    fn rejects_unknown_commands_and_arguments() {
        assert_eq!(parse_command("reboot"), Err(ParseError::UnknownCommand));
        assert_eq!(
            parse_command("mem extra"),
            Err(ParseError::UnexpectedArguments)
        );
        assert_eq!(
            parse_command("uptime extra"),
            Err(ParseError::UnexpectedArguments)
        );
        assert_eq!(
            parse_command("help clear"),
            Err(ParseError::UnexpectedArguments)
        );
    }

    #[test]
    fn tokenizes_quotes_escapes_and_variable_expansion() {
        let parsed = parse_line(r#"echo 'literal $HOME' "$HOME" "a\"b\\c" $?"#, 7, |name| {
            (name == "HOME").then(|| "/home/udin".into())
        })
        .unwrap()
        .unwrap();
        assert_eq!(
            parsed.commands[0].arguments,
            ["echo", "literal $HOME", "/home/udin", "a\"b\\c", "7"]
        );
    }

    #[test]
    fn parses_pipelines_redirects_and_background() {
        let parsed = parse_line("cat < in | grep word >> out &", 0, |_| None)
            .unwrap()
            .unwrap();
        assert_eq!(parsed.commands.len(), 2);
        assert_eq!(parsed.commands[0].input.as_deref(), Some("in"));
        assert_eq!(
            parsed.commands[1].output_path(),
            Some(("out", OutputRedirect::Append))
        );
        assert!(parsed.background);
        assert_eq!(
            parse_line("echo > out", 0, |_| None)
                .unwrap()
                .unwrap()
                .commands[0]
                .output_path(),
            Some(("out", OutputRedirect::Truncate))
        );
    }

    #[test]
    fn rejects_malformed_quotes_pipelines_redirects_and_background() {
        assert_eq!(
            parse_line("echo 'unfinished", 0, |_| None),
            Err(ParseError::UnclosedSingleQuote)
        );
        assert_eq!(
            parse_line("echo \"unfinished", 0, |_| None),
            Err(ParseError::UnclosedDoubleQuote)
        );
        assert_eq!(
            parse_line("a | | b", 0, |_| None),
            Err(ParseError::EmptyPipelineSegment)
        );
        assert_eq!(
            parse_line("a |", 0, |_| None),
            Err(ParseError::EmptyPipelineSegment)
        );
        assert_eq!(
            parse_line("echo >", 0, |_| None),
            Err(ParseError::MissingRedirectTarget)
        );
        assert_eq!(
            parse_line("a & b", 0, |_| None),
            Err(ParseError::BackgroundNotFinal)
        );
    }
}
