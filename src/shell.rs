//! A small shell-command parser: enough structure to say which programs a
//! command line runs and with which arguments.
//!
//! `trace` classifies commands by program and arguments (`git show REV:path`,
//! `cat ~/.cache/pip/...`). A regular expression over the raw text cannot
//! tell `git log` from `echo "git log"`, or see through `$(...)`, pipes and
//! `bash -c '...'`. This parser handles the constructs agents actually write:
//!
//! * lists and pipelines: `;`, `&&`, `||`, `&`, `|`, `|&`, newlines;
//! * quoting: single, double, `$'...'`, backslash, line continuations;
//! * command substitution `$(...)` and backticks, process substitution
//!   `<(...)`, subshells `( ... )` and groups `{ ...; }`, all of which are
//!   parsed recursively and reported as commands of their own, down to
//!   `MAX_DEPTH` levels of nesting;
//! * redirections, here-documents (with their bodies) and here-strings;
//! * assignments before a command, comments, and the keywords of `if`,
//!   `while`, `for` and `case`, which are skipped so that the commands inside
//!   them are still seen.
//!
//! It does not expand anything: `$HOME`, globs and `~` stay as written. It
//! never fails; text it cannot make sense of becomes ordinary words.

/// Substitutions and subshells nested deeper than this are not parsed: their
/// text stays part of the enclosing word. No command line an agent writes
/// comes near it, and a limit keeps a pathological one from exhausting the
/// stack.
pub const MAX_DEPTH: usize = 64;

/// One simple command.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Command {
    /// Words after quote removal. `argv[0]` is the program as written.
    pub argv: Vec<String>,
    /// `NAME=value` words that precede the program.
    pub assignments: Vec<(String, String)>,
    /// Redirections as (operator, word), e.g. `("<", "notes.txt")`.
    pub redirects: Vec<(String, String)>,
    /// Bodies of the here-documents attached to this command.
    pub heredocs: Vec<String>,
    /// 0 at top level, +1 for each enclosing subshell or substitution.
    pub depth: usize,
    /// Commands joined by pipes share a pipeline number.
    pub pipeline: usize,
    /// Position in the pipeline; 0 is the first command.
    pub pipe_index: usize,
}

impl Command {
    /// The program name without its directory, e.g. `git` for `/usr/bin/git`.
    pub fn program(&self) -> &str {
        self.argv
            .first()
            .map(|word| word.rsplit('/').next().unwrap_or(word))
            .unwrap_or("")
    }
}

#[derive(Default)]
struct Building {
    argv: Vec<String>,
    assignments: Vec<(String, String)>,
    redirects: Vec<(String, String)>,
    heredoc_delims: Vec<(String, bool)>,
    /// Discard words until the command ends (`for NAME in WORDS`).
    discard: bool,
    /// Discard words up to and including `in` (`case WORD in`).
    until_in: bool,
    /// Discard the next word (`function NAME`).
    skip_next: bool,
    pipe_index: usize,
    pipeline: usize,
}

#[derive(PartialEq)]
enum End {
    Pipe,
    Pipeline,
}

struct Parser {
    chars: Vec<char>,
    pos: usize,
    out: Vec<Command>,
    /// Here-documents whose body starts after the next newline:
    /// (index of the command in `out`, delimiter, strip leading tabs).
    pending: Vec<(usize, String, bool)>,
    next_pipeline: usize,
    case_depth: usize,
}

fn is_meta(c: char) -> bool {
    matches!(
        c,
        ' ' | '\t' | '\n' | ';' | '&' | '|' | '(' | ')' | '<' | '>'
    )
}

fn split_assignment(word: &str) -> Option<(String, String)> {
    let eq = word.find('=')?;
    let name = &word[..eq];
    let name = name.strip_suffix('+').unwrap_or(name);
    let valid = !name.is_empty()
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        && !name.starts_with(|c: char| c.is_ascii_digit());
    valid.then(|| (name.to_string(), word[eq + 1..].to_string()))
}

impl Parser {
    fn new(text: &str, first_pipeline: usize) -> Parser {
        Parser {
            chars: text.chars().collect(),
            pos: 0,
            out: Vec::new(),
            pending: Vec::new(),
            next_pipeline: first_pipeline,
            case_depth: 0,
        }
    }

    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn peek_at(&self, offset: usize) -> Option<char> {
        self.chars.get(self.pos + offset).copied()
    }

    fn starts_with(&self, text: &str) -> bool {
        text.chars()
            .enumerate()
            .all(|(i, c)| self.peek_at(i) == Some(c))
    }

    fn skip_blanks(&mut self) {
        loop {
            match self.peek() {
                Some(' ') | Some('\t') | Some('\r') => self.pos += 1,
                Some('\\') if self.peek_at(1) == Some('\n') => self.pos += 2,
                _ => break,
            }
        }
    }

    fn fresh(&mut self, pipe_index: usize, same_pipeline: Option<usize>) -> Building {
        let pipeline = same_pipeline.unwrap_or_else(|| {
            self.next_pipeline += 1;
            self.next_pipeline - 1
        });
        Building {
            pipe_index,
            pipeline,
            ..Building::default()
        }
    }

    fn finish(&mut self, cur: &mut Building, end: End, depth: usize) {
        let keep = !cur.argv.is_empty() || !cur.redirects.is_empty();
        let (pipeline, pipe_index) = (cur.pipeline, cur.pipe_index);
        if keep {
            let index = self.out.len();
            for (delim, strip) in cur.heredoc_delims.drain(..) {
                self.pending.push((index, delim, strip));
            }
            self.out.push(Command {
                argv: std::mem::take(&mut cur.argv),
                assignments: std::mem::take(&mut cur.assignments),
                redirects: std::mem::take(&mut cur.redirects),
                heredocs: Vec::new(),
                depth,
                pipeline,
                pipe_index,
            });
        }
        *cur = if end == End::Pipe && keep {
            self.fresh(pipe_index + 1, Some(pipeline))
        } else if keep {
            self.fresh(0, None)
        } else {
            // Nothing was emitted: keep the numbering.
            Building {
                pipe_index,
                pipeline,
                ..Building::default()
            }
        };
    }

    fn read_heredocs(&mut self) {
        for (index, delim, strip) in std::mem::take(&mut self.pending) {
            let mut body = String::new();
            while self.pos < self.chars.len() {
                let start = self.pos;
                while self.pos < self.chars.len() && self.chars[self.pos] != '\n' {
                    self.pos += 1;
                }
                let line: String = self.chars[start..self.pos].iter().collect();
                if self.pos < self.chars.len() {
                    self.pos += 1;
                }
                let candidate = if strip {
                    line.trim_start_matches('\t')
                } else {
                    line.as_str()
                };
                if candidate.trim_end_matches('\r') == delim {
                    break;
                }
                body.push_str(&line);
                body.push('\n');
            }
            if let Some(command) = self.out.get_mut(index) {
                command.heredocs.push(body);
            }
        }
    }

    /// Skip a balanced `( ... )` starting at the opening parenthesis.
    fn skip_parens(&mut self) {
        let mut level = 0usize;
        while let Some(c) = self.peek() {
            self.pos += 1;
            match c {
                '(' => level += 1,
                ')' => {
                    level = level.saturating_sub(1);
                    if level == 0 {
                        break;
                    }
                }
                '\\' => self.pos += 1,
                '\'' => {
                    while let Some(q) = self.peek() {
                        self.pos += 1;
                        if q == '\'' {
                            break;
                        }
                    }
                }
                _ => {}
            }
        }
    }

    /// Skip to the parenthesis that closes the one just consumed, without
    /// looking at what is in between.
    fn skip_to_close(&mut self) {
        let mut level = 1usize;
        while let Some(c) = self.peek() {
            self.pos += 1;
            match c {
                '(' => level += 1,
                ')' => {
                    level -= 1;
                    if level == 0 {
                        break;
                    }
                }
                '\\' => self.pos += 1,
                '\'' => {
                    while let Some(q) = self.peek() {
                        self.pos += 1;
                        if q == '\'' {
                            break;
                        }
                    }
                }
                _ => {}
            }
        }
    }

    /// The commands of a nested script (substitution or subshell), which
    /// starts after its opening parenthesis and ends with the closing one.
    /// Past `MAX_DEPTH` the script is skipped instead of parsed.
    fn enter(&mut self, depth: usize) {
        if depth >= MAX_DEPTH {
            self.skip_to_close();
        } else {
            self.list(depth + 1, true);
        }
    }

    /// Parse a nested script (substitution or subshell) up to its closing
    /// parenthesis and return the raw text consumed, parenthesis included.
    fn nested(&mut self, depth: usize) -> String {
        let start = self.pos;
        self.enter(depth);
        self.chars[start..self.pos.min(self.chars.len())]
            .iter()
            .collect()
    }

    fn backtick(&mut self, depth: usize) -> String {
        // At the character after the opening backtick.
        let mut inner = String::new();
        while let Some(c) = self.peek() {
            self.pos += 1;
            match c {
                '`' => break,
                '\\' if matches!(self.peek(), Some('`') | Some('\\') | Some('$')) => {
                    inner.push(self.peek().unwrap_or('\\'));
                    self.pos += 1;
                }
                _ => inner.push(c),
            }
        }
        if depth < MAX_DEPTH {
            let mut sub = Parser::new(&inner, self.next_pipeline);
            sub.list(depth + 1, false);
            self.next_pipeline = sub.next_pipeline;
            self.out.append(&mut sub.out);
        }
        inner
    }

    /// `$`-forms shared by bare and double-quoted text. Returns the text to
    /// put into the word.
    fn dollar(&mut self, depth: usize) -> String {
        // At the `$`.
        if self.starts_with("$((") {
            let start = self.pos;
            self.pos += 1;
            self.skip_parens();
            return self.chars[start..self.pos.min(self.chars.len())]
                .iter()
                .collect();
        }
        if self.starts_with("$(") {
            self.pos += 2;
            let inner = self.nested(depth);
            return format!("$({inner}");
        }
        if self.starts_with("${") {
            let start = self.pos;
            let mut level = 0usize;
            while let Some(c) = self.peek() {
                self.pos += 1;
                match c {
                    '{' => level += 1,
                    '}' => {
                        level = level.saturating_sub(1);
                        if level == 0 {
                            break;
                        }
                    }
                    _ => {}
                }
            }
            return self.chars[start..self.pos].iter().collect();
        }
        self.pos += 1;
        "$".to_string()
    }

    /// Read one word. Returns the text and whether any part was quoted.
    fn word(&mut self, depth: usize) -> (String, bool) {
        let mut text = String::new();
        let mut quoted = false;
        while let Some(c) = self.peek() {
            match c {
                '\'' => {
                    quoted = true;
                    self.pos += 1;
                    while let Some(q) = self.peek() {
                        self.pos += 1;
                        if q == '\'' {
                            break;
                        }
                        text.push(q);
                    }
                }
                '"' => {
                    quoted = true;
                    self.pos += 1;
                    while let Some(q) = self.peek() {
                        match q {
                            '"' => {
                                self.pos += 1;
                                break;
                            }
                            '\\' => {
                                self.pos += 1;
                                match self.peek() {
                                    Some('\n') => self.pos += 1,
                                    Some(e) if matches!(e, '"' | '\\' | '$' | '`') => {
                                        text.push(e);
                                        self.pos += 1;
                                    }
                                    _ => text.push('\\'),
                                }
                            }
                            '$' => text.push_str(&self.dollar(depth)),
                            '`' => {
                                self.pos += 1;
                                let inner = self.backtick(depth);
                                text.push_str(&format!("`{inner}`"));
                            }
                            _ => {
                                text.push(q);
                                self.pos += 1;
                            }
                        }
                    }
                }
                '$' if self.peek_at(1) == Some('\'') => {
                    quoted = true;
                    self.pos += 2;
                    while let Some(q) = self.peek() {
                        self.pos += 1;
                        match q {
                            '\'' => break,
                            '\\' => {
                                let e = self.peek().unwrap_or('\\');
                                self.pos += 1;
                                text.push(match e {
                                    'n' => '\n',
                                    't' => '\t',
                                    'r' => '\r',
                                    other => other,
                                });
                            }
                            _ => text.push(q),
                        }
                    }
                }
                '$' => text.push_str(&self.dollar(depth)),
                '`' => {
                    self.pos += 1;
                    let inner = self.backtick(depth);
                    text.push_str(&format!("`{inner}`"));
                }
                '\\' => {
                    self.pos += 1;
                    match self.peek() {
                        Some('\n') => self.pos += 1,
                        Some(e) => {
                            quoted = true;
                            text.push(e);
                            self.pos += 1;
                        }
                        None => text.push('\\'),
                    }
                }
                c if is_meta(c) => break,
                _ => {
                    text.push(c);
                    self.pos += 1;
                }
            }
        }
        (text, quoted)
    }

    /// Inside `case ... esac`, at the start of a command: the position just
    /// after `pattern)` or `a|b)` when one starts here.
    fn case_pattern_end(&self) -> Option<usize> {
        let mut i = self.pos;
        let mut seen = false;
        let mut last = ' ';
        while let Some(&c) = self.chars.get(i) {
            match c {
                ')' => return seen.then_some(i + 1),
                '\n' | ';' | '&' | '<' | '>' | '(' | '`' => return None,
                ' ' | '\t' => {
                    let next = self.chars[i..]
                        .iter()
                        .find(|c| !matches!(c, ' ' | '\t'))
                        .copied();
                    if !(matches!(next, Some('|') | Some(')')) || last == '|') {
                        return None;
                    }
                }
                _ => {
                    seen = true;
                    last = c;
                }
            }
            i += 1;
        }
        None
    }

    fn push_word(&mut self, cur: &mut Building, word: String, quoted: bool) {
        if cur.discard {
            return;
        }
        if cur.until_in {
            if word == "in" {
                cur.until_in = false;
            }
            return;
        }
        if cur.skip_next {
            cur.skip_next = false;
            return;
        }
        if cur.argv.is_empty() && !quoted {
            match word.as_str() {
                "if" | "then" | "elif" | "else" | "fi" | "do" | "done" | "while" | "until"
                | "{" | "}" | "!" | "time" => return,
                "esac" => {
                    self.case_depth = self.case_depth.saturating_sub(1);
                    return;
                }
                "case" => {
                    self.case_depth += 1;
                    cur.until_in = true;
                    return;
                }
                "for" | "select" => {
                    cur.discard = true;
                    return;
                }
                "function" => {
                    cur.skip_next = true;
                    return;
                }
                "[[" => {
                    // A conditional expression: its operators are not shell
                    // operators. Take everything up to `]]` as plain words.
                    let start = self.pos;
                    while self.pos < self.chars.len() && !self.starts_with("]]") {
                        self.pos += 1;
                    }
                    let inner: String = self.chars[start..self.pos].iter().collect();
                    self.pos = (self.pos + 2).min(self.chars.len());
                    cur.argv.push("[[".into());
                    cur.argv
                        .extend(inner.split_whitespace().map(str::to_string));
                    cur.argv.push("]]".into());
                    return;
                }
                _ => {}
            }
            if let Some(pair) = split_assignment(&word) {
                cur.assignments.push(pair);
                return;
            }
        }
        cur.argv.push(word);
    }

    fn redirect(&mut self, cur: &mut Building, depth: usize) {
        const OPS: [&str; 12] = [
            "<<<", "<<-", "&>>", "<<", "<&", "<>", ">>", ">&", ">|", "&>", "<", ">",
        ];
        if self.starts_with("<(") || self.starts_with(">(") {
            self.pos += 2;
            let inner = self.nested(depth);
            if !cur.discard {
                cur.argv.push(format!("<({inner}"));
            }
            return;
        }
        let Some(op) = OPS.iter().find(|op| self.starts_with(op)) else {
            self.pos += 1;
            return;
        };
        self.pos += op.chars().count();
        self.skip_blanks();
        let (target, _) = self.word(depth);
        if *op == "<<" || *op == "<<-" {
            cur.heredoc_delims.push((target.clone(), *op == "<<-"));
        }
        cur.redirects.push((op.to_string(), target));
    }

    /// Parse commands until the end of the text or, when `closing` is set,
    /// until the parenthesis that closes this nested script.
    fn list(&mut self, depth: usize, closing: bool) {
        let mut cur = self.fresh(0, None);
        loop {
            self.skip_blanks();
            let Some(c) = self.peek() else {
                break;
            };
            let before = self.pos;
            if self.case_depth > 0 && cur.argv.is_empty() && !cur.until_in {
                if let Some(end) = self.case_pattern_end() {
                    self.pos = end;
                    continue;
                }
            }
            match c {
                ')' if closing => {
                    self.pos += 1;
                    break;
                }
                ')' => {
                    // A stray parenthesis ends a `case` pattern.
                    self.pos += 1;
                    if self.case_depth > 0 {
                        cur.argv.clear();
                    }
                }
                '\n' => {
                    self.pos += 1;
                    self.finish(&mut cur, End::Pipeline, depth);
                    self.read_heredocs();
                }
                ';' => {
                    self.pos += 1;
                    if matches!(self.peek(), Some(';') | Some('&')) {
                        self.pos += 1;
                    }
                    self.finish(&mut cur, End::Pipeline, depth);
                }
                '&' => {
                    if self.starts_with("&>") {
                        self.redirect(&mut cur, depth);
                    } else {
                        self.pos += if self.starts_with("&&") { 2 } else { 1 };
                        self.finish(&mut cur, End::Pipeline, depth);
                    }
                }
                '|' => {
                    if self.starts_with("||") {
                        self.pos += 2;
                        self.finish(&mut cur, End::Pipeline, depth);
                    } else {
                        self.pos += if self.starts_with("|&") { 2 } else { 1 };
                        self.finish(&mut cur, End::Pipe, depth);
                    }
                }
                '(' => {
                    let array = before > 0 && self.chars[before - 1] == '=';
                    if array || self.starts_with("((") {
                        self.skip_parens();
                    } else if !cur.argv.is_empty() && self.peek_at(1) == Some(')') {
                        // `name() { ... }`: a function definition.
                        self.pos += 2;
                        cur.argv.clear();
                    } else {
                        self.finish(&mut cur, End::Pipeline, depth);
                        self.pos += 1;
                        self.enter(depth);
                    }
                }
                '<' | '>' => self.redirect(&mut cur, depth),
                '#' => {
                    while self.peek().is_some_and(|c| c != '\n') {
                        self.pos += 1;
                    }
                }
                _ => {
                    let digits = self.chars[self.pos..]
                        .iter()
                        .take_while(|c| c.is_ascii_digit())
                        .count();
                    if digits > 0 && matches!(self.peek_at(digits), Some('<') | Some('>')) {
                        self.pos += digits;
                        self.redirect(&mut cur, depth);
                    } else {
                        let (word, quoted) = self.word(depth);
                        self.push_word(&mut cur, word, quoted);
                    }
                }
            }
            if self.pos == before {
                // Guarantee progress on anything unexpected.
                self.pos += 1;
            }
        }
        self.finish(&mut cur, End::Pipeline, depth);
        if !closing || self.pos >= self.chars.len() {
            self.read_heredocs();
        }
    }
}

/// Parse a command line or script into its simple commands, in the order
/// they are written. Commands inside substitutions come before the command
/// that uses their output.
pub fn parse(script: &str) -> Vec<Command> {
    let mut parser = Parser::new(script, 0);
    parser.list(0, false);
    parser.out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argvs(script: &str) -> Vec<Vec<String>> {
        parse(script).into_iter().map(|c| c.argv).collect()
    }

    fn words(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn lists_and_pipelines() {
        let commands = parse("cd repo && git log --oneline | head -5; ls -la || true &");
        let got: Vec<(Vec<String>, usize, usize)> = commands
            .iter()
            .map(|c| (c.argv.clone(), c.pipeline, c.pipe_index))
            .collect();
        assert_eq!(
            got,
            vec![
                (words(&["cd", "repo"]), 0, 0),
                (words(&["git", "log", "--oneline"]), 1, 0),
                (words(&["head", "-5"]), 1, 1),
                (words(&["ls", "-la"]), 2, 0),
                (words(&["true"]), 3, 0),
            ]
        );
    }

    #[test]
    fn quoting_keeps_words_together_and_hides_operators() {
        assert_eq!(
            argvs(r#"grep -n "git log | head" 'a;b' c\ d $'x\ty'"#),
            vec![words(&[
                "grep",
                "-n",
                "git log | head",
                "a;b",
                "c d",
                "x\ty"
            ])]
        );
        assert_eq!(
            argvs("echo \"git show HEAD~1\""),
            vec![words(&["echo", "git show HEAD~1"])]
        );
    }

    #[test]
    fn substitutions_are_commands_of_their_own() {
        let commands = parse("cat \"$(git rev-parse --git-dir)/packed-refs\" `which python`");
        assert_eq!(commands.len(), 3);
        assert_eq!(commands[0].argv, words(&["git", "rev-parse", "--git-dir"]));
        assert_eq!(commands[0].depth, 1);
        assert_eq!(commands[1].argv, words(&["which", "python"]));
        assert_eq!(commands[2].program(), "cat");
        assert_eq!(commands[2].depth, 0);
        assert_eq!(
            commands[2].argv[1],
            "$(git rev-parse --git-dir)/packed-refs"
        );
        assert_eq!(commands[2].argv[2], "`which python`");
    }

    #[test]
    fn subshells_groups_and_process_substitution() {
        assert_eq!(
            argvs("(cd /tmp && git status); { echo a; echo b; }"),
            vec![
                words(&["cd", "/tmp"]),
                words(&["git", "status"]),
                words(&["echo", "a"]),
                words(&["echo", "b"]),
            ]
        );
        let commands = parse("diff <(git show HEAD:a.py) <(git show origin/main:a.py)");
        assert_eq!(commands.len(), 3);
        assert_eq!(commands[0].argv, words(&["git", "show", "HEAD:a.py"]));
        assert_eq!(
            commands[1].argv,
            words(&["git", "show", "origin/main:a.py"])
        );
        assert_eq!(commands[2].program(), "diff");
    }

    #[test]
    fn redirections_and_assignments() {
        let commands = parse("LC_ALL=C PAGER=cat git log 2>&1 >out.txt < /dev/null");
        assert_eq!(commands.len(), 1);
        let c = &commands[0];
        assert_eq!(c.argv, words(&["git", "log"]));
        assert_eq!(
            c.assignments,
            vec![
                ("LC_ALL".to_string(), "C".to_string()),
                ("PAGER".to_string(), "cat".to_string())
            ]
        );
        assert_eq!(
            c.redirects,
            vec![
                (">&".to_string(), "1".to_string()),
                (">".to_string(), "out.txt".to_string()),
                ("<".to_string(), "/dev/null".to_string()),
            ]
        );
        let commands = parse("sort < .git/packed-refs &> /dev/null");
        assert_eq!(
            commands[0].redirects[0],
            ("<".to_string(), ".git/packed-refs".to_string())
        );
        assert_eq!(commands[0].redirects[1].0, "&>");
    }

    #[test]
    fn heredocs_keep_their_bodies() {
        let script = "cat > notes.py <<'EOF'\nx = 1\ngit log | head\nEOF\npython notes.py\n";
        let commands = parse(script);
        assert_eq!(commands.len(), 2);
        assert_eq!(commands[0].argv, words(&["cat"]));
        assert_eq!(
            commands[0].heredocs,
            vec!["x = 1\ngit log | head\n".to_string()]
        );
        assert_eq!(commands[1].argv, words(&["python", "notes.py"]));
        let commands = parse("cat <<-END | grep a\n\tone\n\tEND\necho done");
        assert_eq!(commands[0].heredocs, vec!["\tone\n".to_string()]);
        assert_eq!(commands[1].argv, words(&["grep", "a"]));
        assert_eq!(commands[2].argv, words(&["echo", "done"]));
    }

    #[test]
    fn here_strings_and_fd_redirects() {
        let commands = parse("git cat-file --batch <<< \"$sha\" 2>/dev/null");
        assert_eq!(commands[0].argv, words(&["git", "cat-file", "--batch"]));
        assert_eq!(
            commands[0].redirects[0],
            ("<<<".to_string(), "$sha".to_string())
        );
        assert_eq!(
            commands[0].redirects[1],
            (">".to_string(), "/dev/null".to_string())
        );
    }

    #[test]
    fn control_flow_keywords_are_skipped() {
        assert_eq!(
            argvs("if git diff --quiet; then echo clean; else git status; fi"),
            vec![
                words(&["git", "diff", "--quiet"]),
                words(&["echo", "clean"]),
                words(&["git", "status"]),
            ]
        );
        assert_eq!(
            argvs("for f in $(git ls-files); do wc -l \"$f\"; done"),
            vec![words(&["git", "ls-files"]), words(&["wc", "-l", "$f"])]
        );
        // The redirection of a loop is kept as a command without a program.
        let commands = parse("while read line; do echo $line; done < list.txt");
        assert_eq!(commands.len(), 3);
        assert_eq!(commands[0].argv, words(&["read", "line"]));
        assert_eq!(commands[1].argv, words(&["echo", "$line"]));
        assert!(commands[2].argv.is_empty());
        assert_eq!(
            commands[2].redirects,
            vec![("<".to_string(), "list.txt".to_string())]
        );
        assert_eq!(
            argvs("case $x in\n  a) git log ;;\n  b|c) git show ;;\nesac\nls"),
            vec![
                words(&["git", "log"]),
                words(&["git", "show"]),
                words(&["ls"])
            ]
        );
        assert_eq!(
            argvs("[[ -f a && -d b ]] && echo yes"),
            vec![
                words(&["[[", "-f", "a", "&&", "-d", "b", "]]"]),
                words(&["echo", "yes"])
            ]
        );
    }

    #[test]
    fn functions_comments_and_continuations() {
        assert_eq!(
            argvs("show() { git show \"$1\"; }\nshow HEAD # trailing comment\n# full line\n"),
            vec![words(&["git", "show", "$1"]), words(&["show", "HEAD"])]
        );
        assert_eq!(
            argvs("git log \\\n  --oneline \\\n  -3"),
            vec![words(&["git", "log", "--oneline", "-3"])]
        );
        assert_eq!(
            argvs("arr=(a b c); echo ${arr[1]}"),
            vec![words(&["echo", "${arr[1]}"])]
        );
        assert_eq!(
            argvs("echo $((1 + 2)) $HOME"),
            vec![words(&["echo", "$((1 + 2))", "$HOME"])]
        );
    }

    #[test]
    fn program_strips_the_directory() {
        let commands = parse("/usr/bin/git status");
        assert_eq!(commands[0].program(), "git");
        assert_eq!(parse("")[..], []);
        assert_eq!(parse("   \n\n  ")[..], []);
    }

    #[test]
    fn deep_nesting_is_cut_off_instead_of_exhausting_the_stack() {
        for (open, close) in [("$(", ")"), ("( ", " )"), ("\"$(", ")\""), ("cat <(", ")")] {
            let text = format!(
                "{}git show origin/main:a.py{}",
                open.repeat(50_000),
                close.repeat(50_000)
            );
            let commands = parse(&text);
            assert!(commands.iter().all(|c| c.depth <= MAX_DEPTH), "{open}");
            assert!(commands.len() <= 2 * MAX_DEPTH + 2, "{open}");
        }
        // Within the limit, the innermost command is still seen.
        let text = format!(
            "{}git show origin/main:a.py{}",
            "$(".repeat(20),
            ")".repeat(20)
        );
        let commands = parse(&text);
        assert!(commands
            .iter()
            .any(|c| c.program() == "git" && c.depth == 20));
        // Past the limit, the text stays part of the enclosing word and the
        // commands after it are still read.
        let text = format!(
            "echo {}git log{} ; git status",
            "$(".repeat(MAX_DEPTH + 5),
            ")".repeat(MAX_DEPTH + 5)
        );
        let commands = parse(&text);
        let last = commands.last().expect("a command");
        assert_eq!(last.argv, words(&["git", "status"]));
        assert_eq!(last.depth, 0);
        assert!(!commands.iter().any(|c| c.argv == words(&["git", "log"])));
    }

    #[test]
    fn malformed_input_does_not_hang_or_panic() {
        for script in [
            "echo \"unterminated",
            "echo 'unterminated",
            "echo $(unterminated",
            "echo `unterminated",
            "cat <<EOF\nno end",
            ")))",
            "((",
            "a | | b",
            "<<<",
            "${",
            "\\",
            "case x in",
            "for",
            "[[ a",
            ">",
            "&>",
            "2>",
        ] {
            let _ = parse(script);
        }
    }
}
