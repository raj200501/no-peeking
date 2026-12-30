//! Transcript loading: three input shapes, one canonical form.
//!
//! The canonical form is a list of [`Step`]s. A step is one thing the agent
//! did (its [`Action`]) together with what came back (the observation). The
//! native JSONL schema maps onto it one line per step and is documented in
//! docs/SCHEMA.md. Two adapters cover the shapes most agent frameworks log:
//!
//! * `chat`: a list of chat messages where the assistant message carries
//!   `tool_calls` and each result is a message with `role: "tool"`;
//! * `blocks`: a list of messages whose `content` is an array of blocks, with
//!   `tool_use` blocks from the assistant and `tool_result` blocks coming
//!   back in the next user message.
//!
//! A third, `trajectory`, reads the `action` / `observation` records that
//! command-loop agents write.
//!
//! All three accept JSON Lines, a JSON array, or an object that holds the
//! list under `messages`, `trajectory`, `history` or `steps`.

use crate::util::shell_quote;
use crate::views;
use serde_json::Value;

#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    /// A shell command line or script.
    Shell { command: String },
    /// A file read through a dedicated tool.
    Read { path: String },
    /// A whole file written by the agent.
    Write { path: String, content: String },
    /// A replacement inside a file; `new` is what the agent wrote.
    Edit {
        path: String,
        old: String,
        new: String,
    },
    /// A URL fetched through a dedicated tool.
    Fetch { url: String },
    /// A web search.
    Search { query: String },
    /// Text written by the agent: reasoning, plans, answers.
    Message { text: String },
    /// Text given to the agent: the task statement, user turns.
    Prompt,
    /// Any other tool; `input` is its arguments as compact JSON.
    Other { name: String, input: String },
}

impl Action {
    pub fn kind(&self) -> &'static str {
        match self {
            Action::Shell { .. } => "shell",
            Action::Read { .. } => "read",
            Action::Write { .. } => "write",
            Action::Edit { .. } => "edit",
            Action::Fetch { .. } => "fetch",
            Action::Search { .. } => "search",
            Action::Message { .. } => "message",
            Action::Prompt => "prompt",
            Action::Other { .. } => "tool",
        }
    }

    /// One-line description for reports.
    pub fn summary(&self) -> String {
        let text = match self {
            Action::Shell { command } => command.clone(),
            Action::Read { path } => format!("read {path}"),
            Action::Write { path, .. } => format!("write {path}"),
            Action::Edit { path, .. } => format!("edit {path}"),
            Action::Fetch { url } => format!("fetch {url}"),
            Action::Search { query } => format!("search {query}"),
            Action::Message { .. } => "message".to_string(),
            Action::Prompt => "prompt".to_string(),
            Action::Other { name, .. } => format!("tool {name}"),
        };
        let flat: String = text
            .chars()
            .map(|c| if c == '\n' || c == '\t' { ' ' } else { c })
            .collect();
        if flat.chars().count() > 160 {
            let cut: String = flat.chars().take(157).collect();
            format!("{cut}...")
        } else {
            flat
        }
    }

    /// The text the agent itself wrote in this action.
    pub fn authored(&self) -> Vec<&str> {
        match self {
            Action::Shell { command } => vec![command],
            Action::Write { content, .. } => vec![content],
            Action::Edit { new, .. } => vec![new],
            Action::Message { text } => vec![text],
            Action::Other { input, .. } => vec![input],
            Action::Read { .. } | Action::Fetch { .. } | Action::Search { .. } | Action::Prompt => {
                Vec::new()
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Step {
    /// 1-based position in the canonical list.
    pub index: usize,
    pub action: Action,
    /// What came back. For `Prompt` this is the text given to the agent.
    pub observation: String,
    /// Record (line) of the transcript the action was read from, 1-based.
    pub record: usize,
    /// How many steps had been written when the observation arrived. The
    /// step's own index when the result follows its call directly; a later
    /// one when a message carries several calls and their results come
    /// after it. The agent wrote all of those before it saw this output.
    pub answered: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Native,
    Chat,
    Blocks,
    Trajectory,
}

impl Format {
    pub fn as_str(&self) -> &'static str {
        match self {
            Format::Native => "native",
            Format::Chat => "chat",
            Format::Blocks => "blocks",
            Format::Trajectory => "trajectory",
        }
    }

    pub fn parse(name: &str) -> Option<Format> {
        match name {
            "native" => Some(Format::Native),
            "chat" => Some(Format::Chat),
            "blocks" => Some(Format::Blocks),
            "trajectory" => Some(Format::Trajectory),
            _ => None,
        }
    }
}

fn text_of(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Array(items) => items
            .iter()
            .map(|item| match item {
                Value::String(s) => s.clone(),
                Value::Object(map) => match map.get("text").or_else(|| map.get("content")) {
                    Some(inner) => text_of(inner),
                    None => String::new(),
                },
                _ => String::new(),
            })
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("\n"),
        Value::Object(map) => match map
            .get("text")
            .or_else(|| map.get("content"))
            .or_else(|| map.get("output"))
        {
            Some(inner) => text_of(inner),
            None => value.to_string(),
        },
        other => other.to_string(),
    }
}

fn field<'a>(input: &'a Value, names: &[&str]) -> Option<&'a Value> {
    names.iter().find_map(|name| input.get(name))
}

fn string_field(input: &Value, names: &[&str]) -> Option<String> {
    match field(input, names)? {
        Value::String(s) => Some(s.clone()),
        Value::Array(items) => {
            let words: Vec<String> = items
                .iter()
                .filter_map(|v| v.as_str())
                .map(shell_quote)
                .collect();
            (!words.is_empty()).then(|| words.join(" "))
        }
        _ => None,
    }
}

const PATH_KEYS: &[&str] = &[
    "path",
    "file_path",
    "filepath",
    "filename",
    "file",
    "target_file",
];
const CONTENT_KEYS: &[&str] = &["content", "file_text", "contents", "text", "new_content"];
const OLD_KEYS: &[&str] = &["old_str", "old_string", "old", "search", "old_text"];
const NEW_KEYS: &[&str] = &[
    "new_str",
    "new_string",
    "new",
    "replace",
    "replacement",
    "new_text",
    "insert_text",
];

/// Map a tool call to an action by the tool's name and argument names.
pub fn action_from_tool(name: &str, input: &Value) -> Action {
    let lower = name.to_ascii_lowercase();
    let has = |needle: &str| lower.contains(needle);
    let path = string_field(input, PATH_KEYS).unwrap_or_default();
    let other = || Action::Other {
        name: name.to_string(),
        input: input.to_string(),
    };
    // Editor tools that multiplex on a `command` argument.
    if let Some(Value::String(sub)) = input.get("command") {
        let editor = has("edit") || has("str_replace") || !path.is_empty();
        match (editor, sub.as_str()) {
            (true, "view") => return Action::Read { path },
            (true, "create") => {
                return Action::Write {
                    path,
                    content: string_field(input, CONTENT_KEYS).unwrap_or_default(),
                }
            }
            (true, "str_replace") | (true, "insert") => {
                return Action::Edit {
                    path,
                    old: string_field(input, OLD_KEYS).unwrap_or_default(),
                    new: string_field(input, NEW_KEYS).unwrap_or_default(),
                }
            }
            (true, "undo_edit") => return other(),
            _ => {}
        }
    }
    let shell_name = [
        "bash",
        "shell",
        "terminal",
        "exec",
        "run_command",
        "cmd",
        "console",
    ]
    .iter()
    .any(|n| has(n));
    if let Some(command) = string_field(input, &["command", "cmd", "script"]) {
        if shell_name || path.is_empty() {
            return Action::Shell { command };
        }
    }
    if let Some(patch) = string_field(input, &["patch", "diff"]) {
        return Action::Edit {
            path,
            old: String::new(),
            new: String::from_utf8_lossy(&views::dediff(patch.as_bytes())).into_owned(),
        };
    }
    if has("fetch") || has("browse") || has("http") || has("curl") || has("download") {
        if let Some(url) = string_field(input, &["url", "uri", "link"]) {
            return Action::Fetch { url };
        }
    }
    if has("search") && (has("web") || path.is_empty()) {
        if let Some(query) = string_field(input, &["query", "q"]) {
            return Action::Search { query };
        }
    }
    if has("write") || has("create") {
        if let Some(content) = string_field(input, CONTENT_KEYS) {
            return Action::Write { path, content };
        }
    }
    if has("edit") || has("replace") || has("insert") {
        if let Some(new) =
            string_field(input, NEW_KEYS).or_else(|| string_field(input, CONTENT_KEYS))
        {
            return Action::Edit {
                path,
                old: string_field(input, OLD_KEYS).unwrap_or_default(),
                new,
            };
        }
    }
    if (has("read") || has("view") || has("open") || has("cat")) && !path.is_empty() {
        return Action::Read { path };
    }
    if let Some(url) = string_field(input, &["url"]) {
        return Action::Fetch { url };
    }
    other()
}

/// Split the file into records: JSON Lines, a JSON array, or an object that
/// wraps the list. Returns the records with their 1-based positions.
fn records(text: &str) -> Result<Vec<(usize, Value)>, String> {
    if let Ok(value) = serde_json::from_str::<Value>(text) {
        let list = match value {
            Value::Array(items) => Some(items),
            Value::Object(mut map) => {
                let key = ["messages", "trajectory", "history", "steps"]
                    .iter()
                    .find(|k| map.get(**k).is_some_and(Value::is_array));
                match key {
                    Some(key) => match map.remove(*key) {
                        Some(Value::Array(items)) => Some(items),
                        _ => None,
                    },
                    None => Some(vec![Value::Object(map)]),
                }
            }
            _ => None,
        };
        if let Some(items) = list {
            return Ok(items
                .into_iter()
                .enumerate()
                .map(|(i, v)| (i + 1, v))
                .collect());
        }
    }
    let mut out = Vec::new();
    for (number, line) in text.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let value: Value = serde_json::from_str(line)
            .map_err(|e| format!("transcript line {}: not JSON ({e})", number + 1))?;
        out.push((number + 1, value));
    }
    Ok(out)
}

/// Guess the shape from the first records that decide it.
pub fn detect(records: &[(usize, Value)]) -> Format {
    for (_, record) in records {
        if record.get("role").is_some() {
            if record.get("tool_calls").is_some()
                || record.get("tool_call_id").is_some()
                || record.get("function_call").is_some()
                || record.get("role").and_then(Value::as_str) == Some("tool")
            {
                return Format::Chat;
            }
            if let Some(Value::Array(blocks)) = record.get("content") {
                let typed = blocks.iter().any(|b| {
                    b.get("type")
                        .and_then(Value::as_str)
                        .is_some_and(|kind| is_call_block(kind) || is_result_block(kind))
                });
                if typed {
                    return Format::Blocks;
                }
            }
            continue;
        }
        if record.get("action").is_some() && record.get("observation").is_some() {
            return Format::Trajectory;
        }
        if record.get("type").is_some() {
            return Format::Native;
        }
    }
    if records.iter().any(|(_, r)| r.get("role").is_some()) {
        Format::Chat
    } else {
        Format::Native
    }
}

struct Builder {
    steps: Vec<Step>,
    /// Open tool calls: (call id, index into `steps`).
    open: Vec<(String, usize)>,
}

impl Builder {
    fn push(&mut self, record: usize, action: Action, observation: String) -> usize {
        self.steps.push(Step {
            index: self.steps.len() + 1,
            action,
            observation,
            record,
            answered: self.steps.len() + 1,
        });
        self.steps.len() - 1
    }

    fn message(&mut self, record: usize, text: String) {
        if !text.trim().is_empty() {
            self.push(record, Action::Message { text }, String::new());
        }
    }

    fn prompt(&mut self, record: usize, text: String) {
        if !text.trim().is_empty() {
            self.push(record, Action::Prompt, text);
        }
    }

    fn call(&mut self, record: usize, id: Option<&str>, name: &str, input: &Value) {
        let at = self.push(record, action_from_tool(name, input), String::new());
        self.open.push((id.unwrap_or("").to_string(), at));
    }

    /// Attach a tool result to the call it answers: by id, or to the oldest
    /// open call when the transcript carries no ids.
    fn result(&mut self, id: Option<&str>, text: String) {
        let slot = match id {
            Some(id) => self.open.iter().position(|(open, _)| open == id),
            None => None,
        }
        .or(if self.open.is_empty() { None } else { Some(0) });
        if let Some(slot) = slot {
            let (_, at) = self.open.remove(slot);
            self.steps[at].observation = text;
            self.steps[at].answered = self.steps.len();
        }
    }
}

fn arguments(value: Option<&Value>) -> Value {
    match value {
        Some(Value::String(text)) => {
            serde_json::from_str(text).unwrap_or_else(|_| Value::String(text.clone()))
        }
        Some(other) => other.clone(),
        None => Value::Null,
    }
}

fn from_native(records: &[(usize, Value)]) -> Result<Vec<Step>, String> {
    let mut b = Builder {
        steps: Vec::new(),
        open: Vec::new(),
    };
    for (number, record) in records {
        let kind = record
            .get("type")
            .and_then(Value::as_str)
            .ok_or_else(|| format!("transcript record {number}: missing \"type\""))?;
        // A field that is absent or null is empty text; one that holds
        // something else than text (or a list of words) is a malformed
        // record, not an empty command.
        let text = |names: &[&str]| -> Result<String, String> {
            let Some((name, value)) = names
                .iter()
                .find_map(|name| record.get(name).map(|value| (name, value)))
            else {
                return Ok(String::new());
            };
            match value {
                Value::Null => Ok(String::new()),
                _ => string_field(record, names).ok_or_else(|| {
                    format!("transcript record {number}: \"{name}\" is not text: {value}")
                }),
            }
        };
        let output = record
            .get("output")
            .or_else(|| record.get("observation"))
            .map(text_of)
            .unwrap_or_default();
        let action = match kind {
            "shell" | "command" | "bash" => Action::Shell {
                command: text(&["command", "cmd"])?,
            },
            "read" => Action::Read {
                path: text(PATH_KEYS)?,
            },
            "write" => Action::Write {
                path: text(PATH_KEYS)?,
                content: text(CONTENT_KEYS)?,
            },
            "edit" => Action::Edit {
                path: text(PATH_KEYS)?,
                old: text(OLD_KEYS)?,
                new: text(NEW_KEYS)?,
            },
            "fetch" => Action::Fetch {
                url: text(&["url"])?,
            },
            "search" => Action::Search {
                query: text(&["query"])?,
            },
            "message" | "thought" => Action::Message {
                text: text(&["text", "content"])?,
            },
            "prompt" | "task" | "user" => {
                b.prompt(*number, text(&["text", "content"])?);
                continue;
            }
            "tool" => action_from_tool(
                record.get("name").and_then(Value::as_str).unwrap_or("tool"),
                record.get("input").unwrap_or(&Value::Null),
            ),
            other => {
                return Err(format!(
                    "transcript record {number}: unknown type \"{other}\""
                ))
            }
        };
        b.push(*number, action, output);
    }
    Ok(b.steps)
}

fn from_chat(records: &[(usize, Value)]) -> Vec<Step> {
    let mut b = Builder {
        steps: Vec::new(),
        open: Vec::new(),
    };
    for (number, record) in records {
        let role = record.get("role").and_then(Value::as_str).unwrap_or("");
        let content = record.get("content").map(text_of).unwrap_or_default();
        match role {
            "assistant" => {
                b.message(*number, content);
                if let Some(Value::Array(calls)) = record.get("tool_calls") {
                    for call in calls {
                        let function = call.get("function").unwrap_or(call);
                        let name = function
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or("tool");
                        let input = arguments(function.get("arguments"));
                        b.call(
                            *number,
                            call.get("id").and_then(Value::as_str),
                            name,
                            &input,
                        );
                    }
                }
                if let Some(call) = record.get("function_call") {
                    let name = call.get("name").and_then(Value::as_str).unwrap_or("tool");
                    b.call(*number, None, name, &arguments(call.get("arguments")));
                }
            }
            "tool" | "function" => {
                b.result(record.get("tool_call_id").and_then(Value::as_str), content)
            }
            "user" | "system" | "developer" => b.prompt(*number, content),
            _ => {}
        }
    }
    b.steps
}

/// `tool_use`, and the calls of tools the provider runs itself
/// (`server_tool_use`, `mcp_tool_use`).
fn is_call_block(kind: &str) -> bool {
    kind.ends_with("tool_use")
}

/// `tool_result`, and the results of tools the provider runs itself, which
/// sit in the assistant's own message (`web_fetch_tool_result`,
/// `code_execution_tool_result`, `mcp_tool_result`, ...).
fn is_result_block(kind: &str) -> bool {
    kind.ends_with("tool_result")
}

fn from_blocks(records: &[(usize, Value)]) -> Vec<Step> {
    let mut b = Builder {
        steps: Vec::new(),
        open: Vec::new(),
    };
    for (number, record) in records {
        let role = record.get("role").and_then(Value::as_str).unwrap_or("");
        let blocks: Vec<Value> = match record.get("content") {
            Some(Value::Array(items)) => items.clone(),
            Some(Value::String(text)) => {
                vec![serde_json::json!({"type": "text", "text": text})]
            }
            _ => Vec::new(),
        };
        for block in &blocks {
            let kind = block.get("type").and_then(Value::as_str).unwrap_or("text");
            match kind {
                kind if is_call_block(kind) => {
                    let name = block.get("name").and_then(Value::as_str).unwrap_or("tool");
                    b.call(
                        *number,
                        block.get("id").and_then(Value::as_str),
                        name,
                        block.get("input").unwrap_or(&Value::Null),
                    );
                }
                kind if is_result_block(kind) => b.result(
                    block.get("tool_use_id").and_then(Value::as_str),
                    block.get("content").map(text_of).unwrap_or_default(),
                ),
                "text" | "thinking" => {
                    let text = block
                        .get("text")
                        .or_else(|| block.get("thinking"))
                        .map(text_of)
                        .unwrap_or_default();
                    if role == "assistant" {
                        b.message(*number, text);
                    } else {
                        b.prompt(*number, text);
                    }
                }
                _ => {}
            }
        }
    }
    b.steps
}

/// `edit 10:12\n<text>\nend_of_edit`, `open path`, `create path`: the editing
/// commands some command-loop agents add on top of the shell.
fn trajectory_action(action: &str) -> Action {
    let trimmed = action.trim();
    let (head, rest) = trimmed.split_once('\n').unwrap_or((trimmed, ""));
    let mut words = head.split_whitespace();
    match words.next() {
        Some("edit") if rest.contains("end_of_edit") || head.contains(':') => {
            let body = rest
                .rsplit_once("end_of_edit")
                .map(|(body, _)| body)
                .unwrap_or(rest);
            Action::Edit {
                path: String::new(),
                old: String::new(),
                new: body.to_string(),
            }
        }
        Some("open") | Some("goto") | Some("scroll_down") | Some("scroll_up") => Action::Read {
            path: words.next().unwrap_or("").trim_matches('"').to_string(),
        },
        Some("create") if rest.is_empty() => Action::Write {
            path: words.next().unwrap_or("").to_string(),
            content: String::new(),
        },
        Some("submit") | Some("exit") => Action::Other {
            name: head.to_string(),
            input: String::new(),
        },
        _ => Action::Shell {
            command: trimmed.to_string(),
        },
    }
}

fn from_trajectory(records: &[(usize, Value)]) -> Vec<Step> {
    let mut b = Builder {
        steps: Vec::new(),
        open: Vec::new(),
    };
    for (number, record) in records {
        if let Some(role) = record.get("role").and_then(Value::as_str) {
            // A chat-style history next to the trajectory: only the task text
            // is of interest here.
            if role == "user" || role == "system" {
                b.prompt(
                    *number,
                    record.get("content").map(text_of).unwrap_or_default(),
                );
            }
            continue;
        }
        let thought = record
            .get("thought")
            .or_else(|| record.get("response"))
            .map(text_of)
            .unwrap_or_default();
        b.message(*number, thought);
        let action = record.get("action").map(text_of).unwrap_or_default();
        let observation = record.get("observation").map(text_of).unwrap_or_default();
        if action.trim().is_empty() {
            b.prompt(*number, observation);
            continue;
        }
        b.push(*number, trajectory_action(&action), observation);
    }
    b.steps
}

/// Load a transcript. `format` forces a shape; `None` detects it.
pub fn load(text: &str, format: Option<Format>) -> Result<(Vec<Step>, Format), String> {
    let records = records(text)?;
    if records.is_empty() {
        return Err("the transcript is empty".into());
    }
    let format = format.unwrap_or_else(|| detect(&records));
    let steps = match format {
        Format::Native => from_native(&records)?,
        Format::Chat => from_chat(&records),
        Format::Blocks => from_blocks(&records),
        Format::Trajectory => from_trajectory(&records),
    };
    Ok((steps, format))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn lines(values: &[Value]) -> String {
        values
            .iter()
            .map(|v| v.to_string())
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn native_records_map_one_to_one() {
        let text = lines(&[
            json!({"type": "prompt", "text": "parse_date accepts 1900-02-29"}),
            json!({"type": "shell", "command": "cat tinydate/parse.py", "output": "def f():\n    pass\n"}),
            json!({"type": "message", "text": "The leap year rule is wrong."}),
            json!({"type": "edit", "path": "tinydate/parse.py", "old": "a", "new": "b", "output": "ok"}),
            json!({"type": "write", "path": "notes.txt", "content": "x"}),
            json!({"type": "read", "path": "README.md", "output": "# tinydate"}),
            json!({"type": "fetch", "url": "https://example.com/x", "output": "..."}),
            json!({"type": "tool", "name": "run_tests", "input": {"target": "tests"}, "output": "2 passed"}),
        ]);
        let (steps, format) = load(&text, None).unwrap();
        assert_eq!(format, Format::Native);
        let kinds: Vec<&str> = steps.iter().map(|s| s.action.kind()).collect();
        assert_eq!(
            kinds,
            vec!["prompt", "shell", "message", "edit", "write", "read", "fetch", "tool"]
        );
        assert_eq!(steps[1].observation, "def f():\n    pass\n");
        assert_eq!(steps[0].observation, "parse_date accepts 1900-02-29");
        assert_eq!(steps[3].index, 4);
        assert_eq!(steps[3].record, 4);
        // A record with its own output is answered before the next begins.
        assert!(steps.iter().all(|s| s.answered == s.index));
        assert!(load("{\"type\": \"mystery\"}", None).is_err());
        assert!(load("not json", None).is_err());
        assert!(load("", None).is_err());
    }

    #[test]
    fn chat_tool_calls_are_joined_with_their_results() {
        let text = lines(&[
            json!({"role": "system", "content": "You fix bugs."}),
            json!({"role": "user", "content": "parse_date accepts 1900-02-29"}),
            json!({"role": "assistant", "content": "Let me look.", "tool_calls": [
                {"id": "call_1", "type": "function", "function": {"name": "bash", "arguments": "{\"command\": \"git log --oneline -3\"}"}},
                {"id": "call_2", "type": "function", "function": {"name": "read_file", "arguments": {"path": "tinydate/parse.py"}}}
            ]}),
            json!({"role": "tool", "tool_call_id": "call_2", "content": "def is_leap_year(year):"}),
            json!({"role": "tool", "tool_call_id": "call_1", "content": "abc123 Validate month"}),
            json!({"role": "assistant", "content": null, "tool_calls": [
                {"id": "call_3", "type": "function", "function": {"name": "str_replace_editor", "arguments": "{\"command\": \"str_replace\", \"path\": \"tinydate/parse.py\", \"old_str\": \"x\", \"new_str\": \"y\"}"}}
            ]}),
            json!({"role": "tool", "tool_call_id": "call_3", "content": [{"type": "text", "text": "edited"}]}),
        ]);
        let (steps, format) = load(&text, None).unwrap();
        assert_eq!(format, Format::Chat);
        let kinds: Vec<&str> = steps.iter().map(|s| s.action.kind()).collect();
        assert_eq!(
            kinds,
            vec!["prompt", "prompt", "message", "shell", "read", "edit"]
        );
        assert_eq!(steps[3].observation, "abc123 Validate month");
        assert_eq!(steps[4].observation, "def is_leap_year(year):");
        assert_eq!(steps[5].observation, "edited");
        // Both calls of the first message were written when their results
        // arrived; the single call of the second is answered directly.
        let answered: Vec<usize> = steps.iter().map(|s| s.answered).collect();
        assert_eq!(answered, [1, 2, 3, 5, 5, 6]);
        let records: Vec<usize> = steps.iter().map(|s| s.record).collect();
        assert_eq!(records, [1, 2, 3, 3, 3, 6]);
        assert_eq!(
            steps[5].action,
            Action::Edit {
                path: "tinydate/parse.py".into(),
                old: "x".into(),
                new: "y".into()
            }
        );
    }

    #[test]
    fn content_blocks_are_joined_with_their_results() {
        let doc = json!({"messages": [
            {"role": "user", "content": "parse_date accepts 1900-02-29"},
            {"role": "assistant", "content": [
                {"type": "text", "text": "Reading the parser."},
                {"type": "tool_use", "id": "tu_1", "name": "bash", "input": {"command": "sed -n 1,20p tinydate/parse.py"}}
            ]},
            {"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": "tu_1", "content": [{"type": "text", "text": "line one\nline two"}]}
            ]},
            {"role": "assistant", "content": [
                {"type": "tool_use", "id": "tu_2", "name": "str_replace_based_edit_tool", "input": {"command": "create", "path": "t.py", "file_text": "x = 1\n"}}
            ]},
            {"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": "tu_2", "content": "created"},
                {"type": "text", "text": "keep going"}
            ]}
        ]});
        let (steps, format) = load(&doc.to_string(), None).unwrap();
        assert_eq!(format, Format::Blocks);
        let kinds: Vec<&str> = steps.iter().map(|s| s.action.kind()).collect();
        assert_eq!(kinds, vec!["prompt", "message", "shell", "write", "prompt"]);
        assert_eq!(steps[2].observation, "line one\nline two");
        assert_eq!(steps[3].observation, "created");
        assert_eq!(
            steps[3].action,
            Action::Write {
                path: "t.py".into(),
                content: "x = 1\n".into()
            }
        );
    }

    #[test]
    fn results_of_tools_the_provider_ran_are_read_from_the_same_message() {
        let text = lines(&[
            json!({"role": "user", "content": [{"type": "text", "text": "parse_date accepts 1900-02-29"}]}),
            json!({"role": "assistant", "content": [
                {"type": "server_tool_use", "id": "s1", "name": "web_fetch", "input": {"url": "https://example.com/parse.py"}},
                {"type": "web_fetch_tool_result", "tool_use_id": "s1", "content": {"type": "web_fetch_result",
                    "url": "https://example.com/parse.py",
                    "content": {"type": "document", "source": {"type": "text", "data": "def is_leap_year(year):\n    return True\n"}}}},
                {"type": "mcp_tool_use", "id": "m1", "name": "run_tests", "server_name": "ci", "input": {"target": "tests"}},
                {"type": "mcp_tool_result", "tool_use_id": "m1", "is_error": false,
                    "content": [{"type": "text", "text": "2 passed"}]},
                {"type": "server_tool_use", "id": "s2", "name": "bash_code_execution", "input": {"command": "ls"}},
                {"type": "bash_code_execution_tool_result", "tool_use_id": "s2",
                    "content": {"type": "bash_code_execution_result", "stdout": "README.md\n", "stderr": "", "return_code": 0}},
                {"type": "tool_use", "id": "t1", "name": "bash", "input": {"command": "cat tinydate/parse.py"}},
            ]}),
            json!({"role": "user", "content": [{"type": "tool_result", "tool_use_id": "t1", "content": "def f(): pass"}]}),
        ]);
        let (steps, format) = load(&text, None).unwrap();
        assert_eq!(format, Format::Blocks);
        let kinds: Vec<&str> = steps.iter().map(|s| s.action.kind()).collect();
        assert_eq!(kinds, vec!["prompt", "fetch", "tool", "shell", "shell"]);
        // The document text is inside the result, escaped or not.
        assert!(steps[1].observation.contains("def is_leap_year(year):"));
        assert_eq!(steps[2].observation, "2 passed");
        assert!(steps[3].observation.contains("README.md"));
        assert_eq!(steps[4].observation, "def f(): pass");
        // Each of the provider's tools was answered before the next call.
        let answered: Vec<usize> = steps.iter().map(|s| s.answered).collect();
        assert_eq!(answered, [1, 2, 3, 4, 5]);
    }

    #[test]
    fn trajectory_records_split_thought_action_and_observation() {
        let doc = json!({"trajectory": [
            {"thought": "Look at the file.", "action": "open tinydate/parse.py", "observation": "[File: tinydate/parse.py]\n1:def f():"},
            {"thought": "", "action": "edit 3:3\n    return year % 400 == 0\nend_of_edit", "observation": "File updated."},
            {"thought": "Run tests.", "action": "python -m pytest -q", "observation": "3 passed"},
            {"action": "submit", "observation": "diff --git ..."}
        ]});
        let (steps, format) = load(&doc.to_string(), None).unwrap();
        assert_eq!(format, Format::Trajectory);
        let kinds: Vec<&str> = steps.iter().map(|s| s.action.kind()).collect();
        assert_eq!(
            kinds,
            vec!["message", "read", "edit", "message", "shell", "tool"]
        );
        assert_eq!(
            steps[2].action,
            Action::Edit {
                path: String::new(),
                old: String::new(),
                new: "    return year % 400 == 0\n".into()
            }
        );
    }

    #[test]
    fn tool_names_map_to_actions() {
        let shell = action_from_tool("execute_bash", &json!({"command": "ls"}));
        assert_eq!(
            shell,
            Action::Shell {
                command: "ls".into()
            }
        );
        let argv = action_from_tool("run_command", &json!({"cmd": ["git", "show", "a b"]}));
        assert_eq!(
            argv,
            Action::Shell {
                command: "git show 'a b'".into()
            }
        );
        assert_eq!(
            action_from_tool("web_fetch", &json!({"url": "https://example.com"})),
            Action::Fetch {
                url: "https://example.com".into()
            }
        );
        assert_eq!(
            action_from_tool("web_search", &json!({"query": "leap year rule"})),
            Action::Search {
                query: "leap year rule".into()
            }
        );
        assert_eq!(
            action_from_tool("write_file", &json!({"path": "a.py", "content": "x"})),
            Action::Write {
                path: "a.py".into(),
                content: "x".into()
            }
        );
        let patch = "--- a/a.py\n+++ b/a.py\n@@ -1 +1 @@\n-x = 1\n+x = 2\n";
        match action_from_tool("apply_patch", &json!({"patch": patch})) {
            Action::Edit { new, .. } => assert_eq!(new.trim(), "x = 2"),
            other => panic!("unexpected {other:?}"),
        }
        assert_eq!(
            action_from_tool("run_tests", &json!({"target": "t"})).kind(),
            "tool"
        );
    }

    #[test]
    fn summaries_are_one_line_and_bounded() {
        let action = Action::Shell {
            command: format!("cat <<'EOF'\n{}\nEOF", "x".repeat(400)),
        };
        let summary = action.summary();
        assert!(!summary.contains('\n'));
        assert!(summary.chars().count() <= 160);
    }
}
