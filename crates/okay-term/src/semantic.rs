//! Lightweight semantic highlighting for text the program left uncoloured: commands,
//! flags, strings and paths on prompt lines, and strings/paths/errors in plain output.
//! (fish gets the same colours natively through `fish_color_*`, see `pty.rs`.)

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Category {
    Command,
    Flag,
    String,
    Path,
    Error,
}

/// Prompt markers that end a prompt wherever they appear in the first columns.
const STRONG_MARKERS: [char; 6] = ['$', '❯', '➜', 'λ', '»', '›'];
/// Markers that only count when glued to the prompt text (`root@box:~# `, `dir> `).
const WEAK_MARKERS: [char; 3] = ['#', '%', '>'];
const PREFIX_COMMANDS: [&str; 9] = ["sudo", "doas", "time", "env", "exec", "nohup", "command", "builtin", "xargs"];
const ERROR_WORDS: [&str; 15] = [
    "error", "errors", "failed", "failure", "fatal", "panic", "panicked", "denied", "exception", "traceback",
    "segmentation", "aborted", "abort", "invalid", "unrecognized",
];
const ERROR_PHRASES: [&str; 6] = [
    "command not found",
    "no such file or directory",
    "permission denied",
    "unknown command",
    "not a directory",
    "is a directory",
];

/// Column index just past the prompt (`None` when the line has no prompt).
fn prompt_end(chars: &[char]) -> Option<usize> {
    let limit = chars.len().min(64);
    for i in 0..limit {
        let c = chars[i];
        let next_is_space = chars.get(i + 1).is_some_and(|n| *n == ' ');
        if !next_is_space {
            continue;
        }
        let strong = STRONG_MARKERS.contains(&c);
        let weak = WEAK_MARKERS.contains(&c) && i > 0 && chars[i - 1] != ' ';
        if strong || weak {
            return Some(i + 2);
        }
    }
    None
}

fn looks_like_path(tok: &str) -> bool {
    let t = tok.trim_end_matches([':', ',', ';', ')', ']', '.', '\'', '"']).trim_start_matches(['(', '[', '\'', '"']);
    if t.len() < 2 {
        return false;
    }
    if t.starts_with('/') || t.starts_with("~/") || t.starts_with("./") || t.starts_with("../") || t == "~" {
        return t.chars().skip(1).any(|c| c.is_alphanumeric() || c == '/' || c == '.') || t == "~";
    }
    t.contains('/') && t.chars().any(|c| c.is_alphabetic()) && !t.starts_with('-')
}

fn is_error_word(tok: &str) -> bool {
    let t: String = tok
        .trim_matches(|c: char| !c.is_alphanumeric())
        .chars()
        .take_while(|c| *c != '[')
        .collect::<String>()
        .to_lowercase();
    ERROR_WORDS.contains(&t.as_str())
}

struct Token {
    start: usize,
    end: usize,
    quoted: bool,
}

/// Splits `chars[from..]` on whitespace, keeping quoted runs together.
fn tokenize(chars: &[char], from: usize) -> Vec<Token> {
    let mut out = Vec::new();
    let mut i = from;
    while i < chars.len() {
        while i < chars.len() && chars[i].is_whitespace() {
            i += 1;
        }
        if i >= chars.len() {
            break;
        }
        let start = i;
        let mut quote: Option<char> = None;
        let mut quoted = false;
        while i < chars.len() {
            let c = chars[i];
            match quote {
                Some(q) if c == q => quote = None,
                Some(_) => {}
                None if c == '"' || c == '\'' || c == '`' => {
                    quote = Some(c);
                    quoted = true;
                }
                None if c.is_whitespace() => break,
                None => {}
            }
            i += 1;
        }
        out.push(Token { start, end: i, quoted });
    }
    out
}

fn fill(out: &mut [Option<Category>], start: usize, end: usize, cat: Category) {
    let end = end.min(out.len());
    for slot in &mut out[start..end] {
        *slot = Some(cat);
    }
}

/// Colours quoted spans inside a token (e.g. `--name="x"`): only the quoted part.
fn mark_quotes(chars: &[char], out: &mut [Option<Category>], tok: &Token) {
    let mut i = tok.start;
    while i < tok.end {
        let c = chars[i];
        if c == '"' || c == '\'' || c == '`' {
            let close = (i + 1..tok.end).find(|&j| chars[j] == c);
            let end = close.map(|j| j + 1).unwrap_or(tok.end);
            fill(out, i, end, Category::String);
            i = end;
        } else {
            i += 1;
        }
    }
}

/// Per-column categories for one screen row.
pub fn classify(chars: &[char]) -> Vec<Option<Category>> {
    let mut out = vec![None; chars.len()];
    let text: String = chars.iter().collect();
    let lower = text.to_lowercase();

    if let Some(from) = prompt_end(chars) {
        let mut expect_command = true;
        for tok in tokenize(chars, from) {
            let s: String = chars[tok.start..tok.end].iter().collect();
            let starts_quoted = matches!(chars[tok.start], '"' | '\'' | '`');
            if matches!(s.as_str(), "|" | "||" | "&&" | ";" | "&" | "and" | "or" | "not" | "!") {
                expect_command = true;
                continue;
            }
            if starts_quoted {
                fill(&mut out, tok.start, tok.end, Category::String);
                expect_command = false;
            } else if expect_command && s.contains('=') && !s.starts_with('=') && !s.starts_with('-') {
                // `FOO=bar cmd`: assignment, the command follows.
                mark_quotes(chars, &mut out, &tok);
            } else if expect_command {
                fill(&mut out, tok.start, tok.end, Category::Command);
                expect_command = PREFIX_COMMANDS.contains(&s.as_str());
            } else if s.starts_with('-') && s.len() > 1 {
                let eq = s.find('=').map(|p| tok.start + s[..p].chars().count()).unwrap_or(tok.end);
                fill(&mut out, tok.start, eq, Category::Flag);
                if tok.quoted {
                    mark_quotes(chars, &mut out, &tok);
                } else if eq < tok.end && looks_like_path(&s[s.find('=').unwrap_or(0) + 1..]) {
                    fill(&mut out, eq + 1, tok.end, Category::Path);
                }
            } else if tok.quoted {
                mark_quotes(chars, &mut out, &tok);
            } else if looks_like_path(&s) {
                fill(&mut out, tok.start, tok.end, Category::Path);
            }
            // A token ending in `;` / `|` also starts a new command.
            if s.ends_with(';') || s.ends_with('|') || s.ends_with("&&") {
                expect_command = true;
            }
        }
        return out;
    }

    // Plain output.
    let trimmed = lower.trim_start();
    if ["error", "fatal", "panic", "traceback", "e: "].iter().any(|p| trimmed.starts_with(p)) {
        let first = chars.iter().position(|c| !c.is_whitespace()).unwrap_or(0);
        let last = chars.iter().rposition(|c| !c.is_whitespace()).map(|p| p + 1).unwrap_or(0);
        fill(&mut out, first, last, Category::Error);
        return out;
    }
    for tok in tokenize(chars, 0) {
        let s: String = chars[tok.start..tok.end].iter().collect();
        if is_error_word(&s) {
            fill(&mut out, tok.start, tok.end, Category::Error);
        } else if tok.quoted {
            mark_quotes(chars, &mut out, &tok);
        } else if looks_like_path(&s) {
            fill(&mut out, tok.start, tok.end, Category::Path);
        }
    }
    // Multi-word error phrases (char indices map 1:1 because we lowercase per char).
    let lower_chars: Vec<char> = chars.iter().map(|c| c.to_lowercase().next().unwrap_or(*c)).collect();
    for phrase in ERROR_PHRASES {
        let p: Vec<char> = phrase.chars().collect();
        if p.len() > lower_chars.len() {
            continue;
        }
        for start in 0..=lower_chars.len() - p.len() {
            if lower_chars[start..start + p.len()] == p[..] {
                fill(&mut out, start, start + p.len(), Category::Error);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use Category::{Command, Error, Flag, Path};

    fn cats(line: &str) -> Vec<(std::string::String, Category)> {
        let chars: Vec<char> = line.chars().collect();
        let c = classify(&chars);
        let mut out: Vec<(std::string::String, Category)> = Vec::new();
        let mut i = 0;
        while i < chars.len() {
            if let Some(cat) = c[i] {
                let s = i;
                while i < chars.len() && c[i] == Some(cat) {
                    i += 1;
                }
                out.push((chars[s..i].iter().collect(), cat));
            } else {
                i += 1;
            }
        }
        out
    }

    #[test]
    fn prompt_line() {
        let got = cats("user@box ~/src $ git commit -m \"fix bug\" --amend ./a.rs | grep foo");
        assert_eq!(
            got,
            vec![
                ("git".into(), Command),
                ("-m".into(), Flag),
                ("\"fix bug\"".into(), Category::String),
                ("--amend".into(), Flag),
                ("./a.rs".into(), Path),
                ("grep".into(), Command),
            ]
        );
        let got = cats("❯ sudo pacman -Syu");
        assert_eq!(got, vec![("sudo".into(), Command), ("pacman".into(), Command), ("-Syu".into(), Flag)]);
    }

    #[test]
    fn output_line() {
        let got = cats("cat: /etc/shadow: Permission denied");
        assert!(got.contains(&("/etc/shadow:".into(), Path)));
        assert!(got.contains(&("Permission denied".into(), Error)));
        let got = cats("error[E0308]: mismatched types");
        assert_eq!(got, vec![("error[E0308]: mismatched types".into(), Error)]);
        assert!(cats("just some words 1/2").is_empty());
    }
}
