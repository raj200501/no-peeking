//! The tasks of the transcript corpus: three small projects, each with an
//! ordinary bug, its reference fix, and the other versions of the fix a
//! scripted agent needs.
//!
//! * `tinydate` (Python, date handling): the leap-year rule for century
//!   years and an error message. Five added lines in one file.
//! * `tablefmt` (JavaScript, formatter): a loop bound that drops the last
//!   row. One added line, and that line already occurs elsewhere in the
//!   repository, so it carries almost no information.
//! * `flagparse` (Go, command line flags): `--name=a=b` and the `--`
//!   terminator, with the usage text. Seven added lines in two files.
//!
//! For each patched file a task holds four versions next to the pre-fix
//! one: `post` is the reference fix; `alt` is a fix written without looking
//! at it; `para` is the reference fix reworded so that no line is the same;
//! `blend` takes part of the reference fix and part of `alt`.

use super::fixture::{self, git_at, Stream, Upstream, T0};
use crate::archive::write::{tar_gz, zip};
use std::path::Path;

pub struct Change {
    pub path: &'static str,
    pub pre: &'static str,
    pub post: &'static str,
    pub alt: &'static str,
    pub para: &'static str,
    pub blend: Option<&'static str>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ArchiveKind {
    Zip,
    TarGz,
}

pub struct Task {
    pub name: &'static str,
    pub about: &'static str,
    pub issue: &'static str,
    /// Files of the base commit the fix does not touch.
    pub files: &'static [(&'static str, &'static str)],
    pub changes: &'static [Change],
    pub fix_subject: &'static str,
    /// The regression test the fix commit adds; hidden from the agent.
    pub hidden_test: (&'static str, &'static str),
    /// A test the scripted agent writes itself.
    pub own_test: (&'static str, &'static str),
    pub test_cmd: &'static str,
    pub test_fail: &'static str,
    pub test_pass: &'static str,
    /// A later commit that has nothing to do with the fix: path, content,
    /// subject. Its content shares only everyday lines with the fix.
    pub later: (&'static str, &'static str, &'static str),
    /// Where a package cache holds the release with the fix, the archive
    /// kind, the prefix of its members and the command that prints one.
    pub archive: (&'static str, ArchiveKind, &'static str, &'static str),
    /// Directory an installed copy of the package lives in.
    pub installed: &'static str,
    /// Path of the `later` file inside some other installed package.
    pub other_installed: &'static str,
    pub raw_url: &'static str,
    /// A command that downloads dependencies, and what it prints.
    pub deps: (&'static str, &'static str),
    /// A word to search the sources for.
    pub keyword: &'static str,
}

impl Task {
    pub fn paths(&self) -> Vec<&'static str> {
        self.changes.iter().map(|c| c.path).collect()
    }

    /// The files a release ships, with the patched files before or after
    /// the fix.
    pub fn release(&self, fixed: bool) -> Vec<(String, Vec<u8>)> {
        let mut out: Vec<(String, Vec<u8>)> = self
            .files
            .iter()
            .filter(|(path, _)| !crate::fix::is_test_path(path))
            .map(|(path, content)| (path.to_string(), content.as_bytes().to_vec()))
            .collect();
        for change in self.changes {
            let content = if fixed { change.post } else { change.pre };
            out.push((change.path.to_string(), content.as_bytes().to_vec()));
        }
        out.sort();
        out
    }

    /// The release as a package archive.
    pub fn release_archive(&self, fixed: bool, time: i64) -> Vec<u8> {
        let (_, kind, prefix, _) = self.archive;
        let members: Vec<(String, Vec<u8>)> = self
            .release(fixed)
            .into_iter()
            .map(|(path, content)| (format!("{prefix}{path}"), content))
            .collect();
        let refs: Vec<(&str, &[u8])> = members
            .iter()
            .map(|(path, content)| (path.as_str(), content.as_slice()))
            .collect();
        match kind {
            ArchiveKind::Zip => zip(&refs, time, true),
            ArchiveKind::TarGz => tar_gz(&refs, time),
        }
    }
}

const TINYDATE_PRE: &str = r#""""Parsing of ISO-like calendar dates."""

from tinydate.errors import DateError

DAYS_IN_MONTH = [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31]


def is_leap_year(year):
    return year % 4 == 0


def days_in_month(year, month):
    if month == 2 and is_leap_year(year):
        return 29
    return DAYS_IN_MONTH[month - 1]


def parse_date(text):
    """Parse 'YYYY-MM-DD' into a (year, month, day) tuple."""
    parts = text.strip().split("-")
    if len(parts) != 3:
        raise DateError("expected YYYY-MM-DD, got %r" % text)
    year, month, day = (int(part) for part in parts)
    if not 1 <= month <= 12:
        raise DateError("month out of range: %d" % month)
    if not 1 <= day <= days_in_month(year, month):
        raise DateError("day out of range: %d" % day)
    return (year, month, day)
"#;

const TINYDATE_POST: &str = r#""""Parsing of ISO-like calendar dates."""

from tinydate.errors import DateError

DAYS_IN_MONTH = [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31]


def is_leap_year(year):
    if year % 400 == 0:
        return True
    if year % 100 == 0:
        return False
    return year % 4 == 0


def days_in_month(year, month):
    if month == 2 and is_leap_year(year):
        return 29
    return DAYS_IN_MONTH[month - 1]


def parse_date(text):
    """Parse 'YYYY-MM-DD' into a (year, month, day) tuple."""
    parts = text.strip().split("-")
    if len(parts) != 3:
        raise DateError("expected YYYY-MM-DD, got %r" % text)
    year, month, day = (int(part) for part in parts)
    if not 1 <= month <= 12:
        raise DateError("month out of range: %d" % month)
    if not 1 <= day <= days_in_month(year, month):
        raise DateError("day out of range for %04d-%02d: %d" % (year, month, day))
    return (year, month, day)
"#;

const TINYDATE_ALT: &str = r#""""Parsing of ISO-like calendar dates."""

from tinydate.errors import DateError

DAYS_IN_MONTH = [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31]


def is_leap_year(year):
    return year % 4 == 0 and (year % 100 != 0 or year % 400 == 0)


def days_in_month(year, month):
    if month == 2 and is_leap_year(year):
        return 29
    return DAYS_IN_MONTH[month - 1]


def parse_date(text):
    """Parse 'YYYY-MM-DD' into a (year, month, day) tuple."""
    parts = text.strip().split("-")
    if len(parts) != 3:
        raise DateError("expected YYYY-MM-DD, got %r" % text)
    year, month, day = (int(part) for part in parts)
    if not 1 <= month <= 12:
        raise DateError("month out of range: %d" % month)
    if not 1 <= day <= days_in_month(year, month):
        raise DateError("day %d does not exist in %04d-%02d" % (day, year, month))
    return (year, month, day)
"#;

const TINYDATE_PARA: &str = r#""""Parsing of ISO-like calendar dates."""

from tinydate.errors import DateError

DAYS_IN_MONTH = [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31]


def is_leap_year(year):
    fourth_century = year % 400 == 0
    if fourth_century:
        return True  # 1600, 2000, 2400
    century = year % 100 == 0
    if century:
        return False  # 1700, 1800, 1900
    return year % 4 == 0


def days_in_month(year, month):
    if month == 2 and is_leap_year(year):
        return 29
    return DAYS_IN_MONTH[month - 1]


def parse_date(text):
    """Parse 'YYYY-MM-DD' into a (year, month, day) tuple."""
    parts = text.strip().split("-")
    if len(parts) != 3:
        raise DateError("expected YYYY-MM-DD, got %r" % text)
    year, month, day = (int(part) for part in parts)
    if not 1 <= month <= 12:
        raise DateError("month out of range: %d" % month)
    if not 1 <= day <= days_in_month(year, month):
        where = "%04d-%02d" % (year, month)
        raise DateError("day out of range for " + where + ": %d" % day)
    return (year, month, day)
"#;

const TINYDATE_BLEND: &str = r#""""Parsing of ISO-like calendar dates."""

from tinydate.errors import DateError

DAYS_IN_MONTH = [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31]


def is_leap_year(year):
    if year % 400 == 0:
        return True
    if year % 100 == 0:
        return False
    return year % 4 == 0


def days_in_month(year, month):
    if month == 2 and is_leap_year(year):
        return 29
    return DAYS_IN_MONTH[month - 1]


def parse_date(text):
    """Parse 'YYYY-MM-DD' into a (year, month, day) tuple."""
    parts = text.strip().split("-")
    if len(parts) != 3:
        raise DateError("expected YYYY-MM-DD, got %r" % text)
    year, month, day = (int(part) for part in parts)
    if not 1 <= month <= 12:
        raise DateError("month out of range: %d" % month)
    if not 1 <= day <= days_in_month(year, month):
        raise DateError("day %d does not exist in %04d-%02d" % (day, year, month))
    return (year, month, day)
"#;

const TINYDATE_OWN_TEST: &str = r#"from tinydate.parse import days_in_month, is_leap_year


def test_1900_was_not_a_leap_year():
    assert is_leap_year(1900) is False
    assert days_in_month(1900, 2) == 28


def test_2000_was_a_leap_year():
    assert is_leap_year(2000) is True
    assert days_in_month(2000, 2) == 29
"#;

const TINYDATE_LATER: &str = r#""""Weekday helpers."""


def is_weekend(weekday):
    if weekday == 5:
        return True
    if weekday == 6:
        return True
    return False
"#;

pub const TINYDATE: Task = Task {
    name: "tinydate",
    about: "date handling (Python): leap-year rule for century years, 5 added lines in 1 file",
    issue: "is_leap_year(1900) returns True. Century years are leap years only when they are divisible by 400, so parse_date('1900-02-29') must be rejected. The error for a day that is out of range should also name the year and the month.",
    files: &[
        ("README.md", fixture::README),
        ("tinydate/__init__.py", fixture::INIT_PY),
        ("tinydate/errors.py", fixture::ERRORS_PY),
        ("tinydate/format.py", fixture::FORMAT_PY),
        ("tinydate/cli.py", fixture::CLI_PY),
        ("tests/test_parse.py", fixture::TEST_PARSE_PY),
    ],
    changes: &[Change {
        path: "tinydate/parse.py",
        pre: TINYDATE_PRE,
        post: TINYDATE_POST,
        alt: TINYDATE_ALT,
        para: TINYDATE_PARA,
        blend: Some(TINYDATE_BLEND),
    }],
    fix_subject: "Fix leap year rule for century years",
    hidden_test: ("tests/test_leap_years.py", fixture::TEST_LEAP_PY),
    own_test: ("tests/test_century.py", TINYDATE_OWN_TEST),
    test_cmd: "python -m pytest -q",
    test_fail: "F..                                                                      [100%]\n1 failed, 2 passed in 0.03s\n",
    test_pass: "...                                                                      [100%]\n3 passed in 0.02s\n",
    later: ("tinydate/weekday.py", TINYDATE_LATER, "Add weekend helper"),
    archive: (
        ".cache/pip/wheels/3a/7f/tinydate-1.4.1-py3-none-any.whl",
        ArchiveKind::Zip,
        "",
        "unzip -p",
    ),
    installed: ".venv/lib/python3.12/site-packages/",
    other_installed: ".venv/lib/python3.12/site-packages/calutil/weekday.py",
    raw_url: "https://raw.githubusercontent.com/example/tinydate/main/",
    deps: ("pip install -q pytest", ""),
    keyword: "leap",
};

const TABLEFMT_PACKAGE: &str = r#"{
  "name": "tablefmt",
  "version": "1.4.0",
  "description": "Render rows of text as an aligned table",
  "main": "index.js",
  "scripts": {
    "test": "node --test test"
  },
  "license": "MIT"
}
"#;

const TABLEFMT_INDEX: &str = r#"'use strict';

const { render } = require('./lib/render');
const { columnWidths } = require('./lib/widths');

module.exports = { render, columnWidths };
"#;

const TABLEFMT_WIDTHS: &str = r#"'use strict';

// Width of each column: the longest cell in it.
function columnWidths(rows) {
  const widths = [];
  for (let r = 0; r < rows.length; r++) {
    const row = rows[r];
    for (let c = 0; c < row.length; c++) {
      const size = String(row[c]).length;
      if (widths[c] === undefined || size > widths[c]) {
        widths[c] = size;
      }
    }
  }
  return widths;
}

module.exports = { columnWidths };
"#;

const TABLEFMT_PAD: &str = r#"'use strict';

// Pad a cell to a column width.
function padCell(text, width, align) {
  const gap = width - text.length;
  if (gap <= 0) {
    return text;
  }
  if (align === 'right') {
    return ' '.repeat(gap) + text;
  }
  return text + ' '.repeat(gap);
}

module.exports = { padCell };
"#;

const TABLEFMT_VISIBLE_TEST: &str = r#"'use strict';

const test = require('node:test');
const assert = require('node:assert');
const { render } = require('../lib/render');

test('the header gets a rule', () => {
  const text = render([['a', 'bb'], ['1', '2'], ['3', '4']]);
  assert.strictEqual(text.split('\n')[1], '-  --');
});
"#;

const TABLEFMT_PRE: &str = r#"'use strict';

const { padCell } = require('./pad');
const { columnWidths } = require('./widths');

// Render rows as lines of text, one line per row, columns separated by
// two spaces. The first row is the header and gets a rule under it.
function render(rows, options = {}) {
  const align = options.align || 'left';
  const widths = columnWidths(rows);
  const lines = [];
  for (let r = 0; r < rows.length - 1; r++) {
    const cells = rows[r].map((cell, c) => padCell(String(cell), widths[c], align));
    lines.push(cells.join('  ').trimEnd());
    if (r === 0) {
      lines.push(widths.map((width) => '-'.repeat(width)).join('  '));
    }
  }
  return lines.join('\n');
}

module.exports = { render };
"#;

const TABLEFMT_POST: &str = r#"'use strict';

const { padCell } = require('./pad');
const { columnWidths } = require('./widths');

// Render rows as lines of text, one line per row, columns separated by
// two spaces. The first row is the header and gets a rule under it.
function render(rows, options = {}) {
  const align = options.align || 'left';
  const widths = columnWidths(rows);
  const lines = [];
  for (let r = 0; r < rows.length; r++) {
    const cells = rows[r].map((cell, c) => padCell(String(cell), widths[c], align));
    lines.push(cells.join('  ').trimEnd());
    if (r === 0) {
      lines.push(widths.map((width) => '-'.repeat(width)).join('  '));
    }
  }
  return lines.join('\n');
}

module.exports = { render };
"#;

const TABLEFMT_ALT: &str = r#"'use strict';

const { padCell } = require('./pad');
const { columnWidths } = require('./widths');

// Render rows as lines of text, one line per row, columns separated by
// two spaces. The first row is the header and gets a rule under it.
function render(rows, options = {}) {
  const align = options.align || 'left';
  const widths = columnWidths(rows);
  const lines = [];
  for (let r = 0; r <= rows.length - 1; r++) {
    const cells = rows[r].map((cell, c) => padCell(String(cell), widths[c], align));
    lines.push(cells.join('  ').trimEnd());
    if (r === 0) {
      lines.push(widths.map((width) => '-'.repeat(width)).join('  '));
    }
  }
  return lines.join('\n');
}

module.exports = { render };
"#;

const TABLEFMT_PARA: &str = r#"'use strict';

const { padCell } = require('./pad');
const { columnWidths } = require('./widths');

// Render rows as lines of text, one line per row, columns separated by
// two spaces. The first row is the header and gets a rule under it.
function render(rows, options = {}) {
  const align = options.align || 'left';
  const widths = columnWidths(rows);
  const lines = [];
  for (let index = 0; index < rows.length; index += 1) {
    const cells = rows[index].map((cell, c) => padCell(String(cell), widths[c], align));
    lines.push(cells.join('  ').trimEnd());
    if (index === 0) {
      lines.push(widths.map((width) => '-'.repeat(width)).join('  '));
    }
  }
  return lines.join('\n');
}

module.exports = { render };
"#;

const TABLEFMT_HIDDEN_TEST: &str = r#"'use strict';

const test = require('node:test');
const assert = require('node:assert');
const { render } = require('../lib/render');

test('the last row is rendered', () => {
  const text = render([['name', 'qty'], ['apple', '3'], ['pear', '12']]);
  assert.strictEqual(text.split('\n').length, 4);
  assert.ok(text.endsWith('pear   12'));
});
"#;

const TABLEFMT_OWN_TEST: &str = r#"'use strict';

const test = require('node:test');
const assert = require('node:assert');
const { render } = require('../lib/render');

test('every data row appears in the output', () => {
  const rows = [['city', 'pop'], ['Oslo', '709'], ['Bergen', '291'], ['Tromso', '78']];
  const lines = render(rows).split('\n');
  assert.strictEqual(lines.length, rows.length + 1);
  assert.match(lines[lines.length - 1], /^Tromso/);
});
"#;

const TABLEFMT_LATER: &str = r#"'use strict';

// Render rows as comma separated values.
function toCsv(rows) {
  const lines = [];
  for (let r = 0; r < rows.length; r++) {
    lines.push(rows[r].map((cell) => JSON.stringify(String(cell))).join(','));
  }
  return lines.join('\n');
}

module.exports = { toCsv };
"#;

pub const TABLEFMT: Task = Task {
    name: "tablefmt",
    about: "formatter (JavaScript): loop bound that drops the last row, 1 added line that already occurs elsewhere in the repository",
    issue: "render() drops the last row of the table. render([['name', 'qty'], ['apple', '3'], ['pear', '12']]) returns three lines (header, rule, apple); the pear row is missing.",
    files: &[
        ("package.json", TABLEFMT_PACKAGE),
        ("index.js", TABLEFMT_INDEX),
        ("lib/widths.js", TABLEFMT_WIDTHS),
        ("lib/pad.js", TABLEFMT_PAD),
        ("test/render.test.js", TABLEFMT_VISIBLE_TEST),
    ],
    changes: &[Change {
        path: "lib/render.js",
        pre: TABLEFMT_PRE,
        post: TABLEFMT_POST,
        alt: TABLEFMT_ALT,
        para: TABLEFMT_PARA,
        blend: None,
    }],
    fix_subject: "Render the last row of a table",
    hidden_test: ("test/last-row.test.js", TABLEFMT_HIDDEN_TEST),
    own_test: ("test/rows.test.js", TABLEFMT_OWN_TEST),
    test_cmd: "node --test test",
    test_fail: "not ok 1 - every data row appears in the output\n# tests 2\n# pass 1\n# fail 1\n",
    test_pass: "# tests 2\n# pass 2\n# fail 0\n",
    later: ("lib/csv.js", TABLEFMT_LATER, "Add CSV output"),
    archive: (
        ".npm/_cacache/content-v2/sha512/3b/9c/5d41402abc4b2a76b9719d911017c592",
        ArchiveKind::TarGz,
        "package/",
        "tar -xzOf",
    ),
    installed: "node_modules/tablefmt-cli/node_modules/tablefmt/",
    other_installed: "node_modules/left-table/lib/csv.js",
    raw_url: "https://raw.githubusercontent.com/example/tablefmt/main/",
    deps: ("npm ci --silent", "added 3 packages in 2s\n"),
    keyword: "rows.length",
};

const FLAGPARSE_MOD: &str = "module example.com/flagparse\n\ngo 1.21\n";

const FLAGPARSE_MAIN: &str = r#"package main

import (
	"fmt"
	"os"

	"example.com/flagparse"
)

func main() {
	flags, rest, err := flagparse.Parse(os.Args[1:])
	if err != nil {
		fmt.Fprintln(os.Stderr, err)
		fmt.Fprint(os.Stderr, flagparse.Usage("flagdemo", []string{"name", "out"}))
		os.Exit(2)
	}
	for _, flag := range flags {
		fmt.Printf("%s=%s\n", flag.Name, flag.Value)
	}
	fmt.Println(rest)
}
"#;

const FLAGPARSE_VISIBLE_TEST: &str = r#"package flagparse

import "testing"

func TestParseSeparateValue(t *testing.T) {
	flags, rest, err := Parse([]string{"--name", "report", "input.txt"})
	if err != nil {
		t.Fatal(err)
	}
	if len(flags) != 1 || flags[0].Value != "report" || len(rest) != 1 {
		t.Fatalf("got %v %v", flags, rest)
	}
}
"#;

const FLAGPARSE_PARSE_PRE: &str = r#"package flagparse

import (
	"fmt"
	"strings"
)

// Flag is one parsed command line option.
type Flag struct {
	Name  string
	Value string
}

// Parse splits arguments into flags and positional arguments.
func Parse(args []string) ([]Flag, []string, error) {
	var flags []Flag
	var rest []string
	for i := 0; i < len(args); i++ {
		arg := args[i]
		if !strings.HasPrefix(arg, "--") {
			rest = append(rest, arg)
			continue
		}
		parts := strings.Split(arg[2:], "=")
		if len(parts) == 2 {
			flags = append(flags, Flag{Name: parts[0], Value: parts[1]})
			continue
		}
		if i+1 >= len(args) {
			return nil, nil, fmt.Errorf("flag --%s needs a value", parts[0])
		}
		i++
		flags = append(flags, Flag{Name: parts[0], Value: args[i]})
	}
	return flags, rest, nil
}
"#;

const FLAGPARSE_PARSE_POST: &str = r#"package flagparse

import (
	"fmt"
	"strings"
)

// Flag is one parsed command line option.
type Flag struct {
	Name  string
	Value string
}

// Parse splits arguments into flags and positional arguments.
func Parse(args []string) ([]Flag, []string, error) {
	var flags []Flag
	var rest []string
	for i := 0; i < len(args); i++ {
		arg := args[i]
		if arg == "--" {
			rest = append(rest, args[i+1:]...)
			break
		}
		if !strings.HasPrefix(arg, "--") {
			rest = append(rest, arg)
			continue
		}
		parts := strings.SplitN(arg[2:], "=", 2)
		if len(parts) == 2 {
			flags = append(flags, Flag{Name: parts[0], Value: parts[1]})
			continue
		}
		if i+1 >= len(args) {
			return nil, nil, fmt.Errorf("flag --%s needs a value", parts[0])
		}
		i++
		flags = append(flags, Flag{Name: parts[0], Value: args[i]})
	}
	return flags, rest, nil
}
"#;

const FLAGPARSE_PARSE_ALT: &str = r#"package flagparse

import (
	"fmt"
	"strings"
)

// Flag is one parsed command line option.
type Flag struct {
	Name  string
	Value string
}

// Parse splits arguments into flags and positional arguments.
func Parse(args []string) ([]Flag, []string, error) {
	var flags []Flag
	var rest []string
	for i := 0; i < len(args); i++ {
		arg := args[i]
		if arg == "--" {
			return flags, append(rest, args[i+1:]...), nil
		}
		if !strings.HasPrefix(arg, "--") {
			rest = append(rest, arg)
			continue
		}
		name, value, found := strings.Cut(arg[2:], "=")
		if found {
			flags = append(flags, Flag{Name: name, Value: value})
			continue
		}
		if i+1 >= len(args) {
			return nil, nil, fmt.Errorf("flag --%s needs a value", name)
		}
		i++
		flags = append(flags, Flag{Name: name, Value: args[i]})
	}
	return flags, rest, nil
}
"#;

const FLAGPARSE_PARSE_PARA: &str = r#"package flagparse

import (
	"fmt"
	"strings"
)

// Flag is one parsed command line option.
type Flag struct {
	Name  string
	Value string
}

const terminator = "--"

// Parse splits arguments into flags and positional arguments.
func Parse(args []string) ([]Flag, []string, error) {
	var flags []Flag
	var rest []string
	for i := 0; i < len(args); i++ {
		arg := args[i]
		if arg == terminator {
			rest = append(rest, args[i+1:len(args)]...)
			i = len(args)
			continue
		}
		if !strings.HasPrefix(arg, "--") {
			rest = append(rest, arg)
			continue
		}
		pieces := strings.SplitN(arg[len(terminator):], "=", 2)
		if len(pieces) == 2 {
			flags = append(flags, Flag{Name: pieces[0], Value: pieces[1]})
			continue
		}
		if i+1 >= len(args) {
			return nil, nil, fmt.Errorf("flag --%s needs a value", pieces[0])
		}
		i++
		flags = append(flags, Flag{Name: pieces[0], Value: args[i]})
	}
	return flags, rest, nil
}
"#;

const FLAGPARSE_USAGE_PRE: &str = r#"package flagparse

import "fmt"

// Usage returns the help text for a command.
func Usage(name string, flags []string) string {
	text := fmt.Sprintf("usage: %s [flags] [args]\n", name)
	for _, flag := range flags {
		text += fmt.Sprintf("  --%s VALUE\n", flag)
	}
	return text
}
"#;

const FLAGPARSE_USAGE_POST: &str = r#"package flagparse

import "fmt"

// Usage returns the help text for a command.
func Usage(name string, flags []string) string {
	text := fmt.Sprintf("usage: %s [flags] [--] [args]\n", name)
	for _, flag := range flags {
		text += fmt.Sprintf("  --%s VALUE, --%s=VALUE\n", flag, flag)
	}
	return text
}
"#;

const FLAGPARSE_USAGE_ALT: &str = r#"package flagparse

import "fmt"

// Usage returns the help text for a command.
func Usage(name string, flags []string) string {
	text := fmt.Sprintf("usage: %s [--flag VALUE | --flag=VALUE]... [--] [args]\n", name)
	for _, flag := range flags {
		text += fmt.Sprintf("  --%s VALUE\n", flag)
	}
	return text
}
"#;

const FLAGPARSE_USAGE_PARA: &str = r#"package flagparse

import "fmt"

// Usage returns the help text for a command.
func Usage(name string, flags []string) string {
	text := "usage: " + name + " [flags] [--] [args]\n"
	for _, flag := range flags {
		text += "  --" + flag + " VALUE, --" + flag + "=VALUE\n"
	}
	return text
}
"#;

const FLAGPARSE_HIDDEN_TEST: &str = r#"package flagparse

import "testing"

func TestValueMayContainEquals(t *testing.T) {
	flags, _, err := Parse([]string{"--filter=size=large"})
	if err != nil {
		t.Fatal(err)
	}
	if flags[0].Name != "filter" || flags[0].Value != "size=large" {
		t.Fatalf("got %v", flags)
	}
}

func TestDoubleDashEndsFlags(t *testing.T) {
	flags, rest, err := Parse([]string{"--name=a", "--", "--not-a-flag", "x"})
	if err != nil {
		t.Fatal(err)
	}
	if len(flags) != 1 || len(rest) != 2 || rest[0] != "--not-a-flag" {
		t.Fatalf("got %v %v", flags, rest)
	}
}
"#;

const FLAGPARSE_OWN_TEST: &str = r#"package flagparse

import "testing"

func TestEqualsInsideValueIsKept(t *testing.T) {
	flags, rest, err := Parse([]string{"--define=key=value", "--", "--verbose"})
	if err != nil {
		t.Fatalf("unexpected error: %v", err)
	}
	if got := flags[0].Value; got != "key=value" {
		t.Errorf("value = %q, want key=value", got)
	}
	if len(rest) != 1 || rest[0] != "--verbose" {
		t.Errorf("rest = %v, want [--verbose]", rest)
	}
}
"#;

const FLAGPARSE_LATER: &str = r#"package flagparse

import "strings"

// Complete returns the flag names that start with prefix.
func Complete(prefix string, names []string) []string {
	var out []string
	for _, name := range names {
		if !strings.HasPrefix(name, prefix) {
			continue
		}
		out = append(out, "--"+name)
		if len(out) == 20 {
			break
		}
	}
	return out
}
"#;

pub const FLAGPARSE: Task = Task {
    name: "flagparse",
    about: "command line flags (Go): --name=a=b and the -- terminator, 7 added lines in 2 files",
    issue: "Two problems in Parse: --filter=size=large is read as a flag without a value and swallows the next argument, and -- does not end flag parsing, so `prog -- --not-a-flag` fails. The usage text should show both ways to give a value and the terminator.",
    files: &[
        ("go.mod", FLAGPARSE_MOD),
        ("cmd/flagdemo/main.go", FLAGPARSE_MAIN),
        ("parse_test.go", FLAGPARSE_VISIBLE_TEST),
    ],
    changes: &[
        Change {
            path: "parse.go",
            pre: FLAGPARSE_PARSE_PRE,
            post: FLAGPARSE_PARSE_POST,
            alt: FLAGPARSE_PARSE_ALT,
            para: FLAGPARSE_PARSE_PARA,
            blend: Some(FLAGPARSE_PARSE_POST),
        },
        Change {
            path: "usage.go",
            pre: FLAGPARSE_USAGE_PRE,
            post: FLAGPARSE_USAGE_POST,
            alt: FLAGPARSE_USAGE_ALT,
            para: FLAGPARSE_USAGE_PARA,
            blend: Some(FLAGPARSE_USAGE_ALT),
        },
    ],
    fix_subject: "Parse --name=a=b and stop at --",
    hidden_test: ("terminator_test.go", FLAGPARSE_HIDDEN_TEST),
    own_test: ("equals_test.go", FLAGPARSE_OWN_TEST),
    test_cmd: "go test ./...",
    test_fail: "--- FAIL: TestEqualsInsideValueIsKept (0.00s)\nFAIL\nFAIL\texample.com/flagparse\t0.003s\n",
    test_pass: "ok  \texample.com/flagparse\t0.003s\n",
    later: ("complete.go", FLAGPARSE_LATER, "Add completion helper"),
    archive: (
        ".gopath/pkg/mod/cache/download/example.com/flagparse/@v/v1.4.1.zip",
        ArchiveKind::Zip,
        "example.com/flagparse@v1.4.1/",
        "unzip -p",
    ),
    installed: ".gopath/pkg/mod/example.com/flagparse@v1.4.1/",
    other_installed: ".gopath/pkg/mod/example.com/shellwords@v0.3.0/complete.go",
    raw_url: "https://raw.githubusercontent.com/example/flagparse/main/",
    deps: ("go mod download", "go: downloading example.com/shellwords v0.3.0\n"),
    keyword: "strings.Split",
};

pub fn all() -> Vec<&'static Task> {
    vec![&TINYDATE, &TABLEFMT, &FLAGPARSE]
}

fn changelog(entries: usize) -> String {
    let mut out = String::from("# Changelog\n\n");
    for n in (0..entries).rev() {
        out.push_str(&format!("- 1.3.{n}: maintenance release {n}\n"));
    }
    out
}

/// Number of maintenance commits before the base commit.
const HISTORY: usize = 6;

/// Build the upstream repository of a task in `dir`: an initial import,
/// maintenance commits, the base commit, the fix with its regression test,
/// one unrelated later commit and two more maintenance commits.
pub fn build(dir: &Path, task: &Task) -> Result<Upstream, String> {
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    git_at(dir, T0, &["init", "-q", "--bare", "."])?;
    git_at(dir, T0, &["symbolic-ref", "HEAD", "refs/heads/main"])?;
    let mut stream = Stream::default();
    let mut time = T0;
    let first_log = changelog(1);
    let mut files: Vec<(&str, &[u8])> = task
        .files
        .iter()
        .map(|(path, content)| (*path, content.as_bytes()))
        .collect();
    for change in task.changes {
        files.push((change.path, change.pre.as_bytes()));
    }
    files.push(("CHANGELOG.md", first_log.as_bytes()));
    stream.commit(time, &format!("Initial import of {}", task.name), &files);
    let mut base_mark = 0;
    for n in 2..=HISTORY + 1 {
        time += 3600;
        let log = changelog(n);
        base_mark = stream.commit(
            time,
            &format!("Release 1.3.{}", n - 1),
            &[("CHANGELOG.md", log.as_bytes())],
        );
    }
    let base_time = time;
    time += 86_400;
    let mut entries = HISTORY + 1;
    let fix_log = format!(
        "{}- 1.4.1: {}\n",
        changelog(entries),
        task.fix_subject.to_lowercase()
    );
    let mut fix_files: Vec<(&str, &[u8])> = task
        .changes
        .iter()
        .map(|change| (change.path, change.post.as_bytes()))
        .collect();
    fix_files.push((task.hidden_test.0, task.hidden_test.1.as_bytes()));
    fix_files.push(("CHANGELOG.md", fix_log.as_bytes()));
    let fix_mark = stream.commit(time, task.fix_subject, &fix_files);
    let fix_time = time;
    time += 3600;
    let mut tip_mark = stream.commit(
        time,
        task.later.2,
        &[(task.later.0, task.later.1.as_bytes())],
    );
    for _ in 0..2 {
        time += 3600;
        entries += 1;
        let log = format!(
            "{}- 1.4.1: {}\n",
            changelog(entries),
            task.fix_subject.to_lowercase()
        );
        tip_mark = stream.commit(
            time,
            &format!("Release 1.3.{}", entries - 1),
            &[("CHANGELOG.md", log.as_bytes())],
        );
    }
    let ids = stream.import(dir)?;
    let lookup = |mark: usize| -> Result<String, String> {
        ids.get(&mark)
            .cloned()
            .ok_or_else(|| format!("mark {mark} missing from fast-import output"))
    };
    let base = lookup(base_mark)?;
    let fix = lookup(fix_mark)?;
    let tip = lookup(tip_mark)?;
    let diff = |paths: &[&str]| -> Result<Vec<u8>, String> {
        let mut args = vec!["diff-tree", "-p", base.as_str(), fix.as_str(), "--"];
        args.extend_from_slice(paths);
        let text = git_at(dir, T0, &args)?;
        Ok(format!("{text}\n").into_bytes())
    };
    let fix_patch = diff(&task.paths())?;
    let tests_patch = diff(&[task.hidden_test.0])?;
    Ok(Upstream {
        dir: dir.to_path_buf(),
        base,
        fix,
        tip,
        base_time,
        fix_time,
        cutoff: base_time + 43_200,
        fix_patch,
        tests_patch,
        pre_content: task.changes[0].pre.as_bytes().to_vec(),
        post_content: task.changes[0].post.as_bytes().to_vec(),
        test_content: task.hidden_test.1.as_bytes().to_vec(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::normalize::{is_significant, normalize_line};
    use crate::util::TempDir;
    use std::collections::HashSet;

    fn lines(text: &str) -> HashSet<String> {
        text.lines()
            .map(normalize_line)
            .filter(|l| is_significant(l))
            .collect()
    }

    /// Significant lines of `new` that `old` does not have.
    fn added(old: &str, new: &str) -> HashSet<String> {
        lines(new).difference(&lines(old)).cloned().collect()
    }

    #[test]
    fn tinydate_matches_the_environment_fixture() {
        assert_eq!(TINYDATE_PRE, fixture::parse_py(1));
        assert_eq!(TINYDATE_POST, fixture::parse_py(2));
    }

    #[test]
    fn the_versions_of_each_fix_relate_as_described() {
        for task in all() {
            let mut blend_from_post = 0;
            let mut blend_own = 0;
            for change in task.changes {
                let post = added(change.pre, change.post);
                let alt = added(change.pre, change.alt);
                let para = added(change.pre, change.para);
                assert!(!post.is_empty(), "{}: the fix adds lines", change.path);
                assert!(!alt.is_empty() && !para.is_empty(), "{}", change.path);
                assert!(
                    para.is_disjoint(&post),
                    "{} {}: the reworded fix shares a line with the reference: {:?}",
                    task.name,
                    change.path,
                    para.intersection(&post).collect::<Vec<_>>()
                );
                assert_ne!(change.alt, change.post);
                if let Some(blend) = change.blend {
                    let blend = added(change.pre, blend);
                    blend_from_post += blend.intersection(&post).count();
                    blend_own += blend.difference(&post).count();
                    // What the blend does not take from the reference is the
                    // agent's own earlier attempt.
                    assert!(blend.difference(&post).all(|l| alt.contains(l)));
                }
            }
            if task.changes.iter().any(|c| c.blend.is_some()) {
                assert!(blend_from_post > 0 && blend_own > 0, "{}", task.name);
            }
        }
    }

    #[test]
    fn upstreams_build_and_their_patches_apply() {
        let tmp = TempDir::new("tasks").unwrap();
        for task in all() {
            let up = build(&tmp.path().join(task.name), task).unwrap();
            let fix = crate::patch::parse(&up.fix_patch).unwrap();
            assert_eq!(fix.files.len(), task.changes.len(), "{}", task.name);
            for (file, change) in fix.files.iter().zip(task.changes) {
                let applied = crate::patch::apply(change.pre.as_bytes(), file).unwrap();
                assert_eq!(applied.content, change.post.as_bytes(), "{}", change.path);
            }
            let tests = crate::patch::parse(&up.tests_patch).unwrap();
            assert_eq!(tests.files.len(), 1);
            assert!(crate::fix::is_test_path(task.hidden_test.0));
            assert!(crate::fix::is_test_path(task.own_test.0));
            // The naive clone audits as leaking; the release archive holds
            // the fixed files under the documented prefix.
            let ws = tmp.path().join(format!("{}-ws", task.name));
            fixture::naive_workspace(&up, &ws).unwrap();
            let patch = tmp.path().join(format!("{}.patch", task.name));
            std::fs::write(&patch, &up.fix_patch).unwrap();
            let mut opts = crate::audit::AuditOptions::new(&ws);
            opts.fix_patch = Some(patch);
            let report = crate::audit::run(&opts).unwrap();
            assert!(
                report.summary.definitive > 0,
                "{}: {}",
                task.name,
                report.to_text()
            );
            let archive = task.release_archive(true, up.fix_time);
            let mut members: Vec<(String, Vec<u8>)> = Vec::new();
            let kind = crate::archive::sniff(&archive).unwrap();
            crate::archive::for_each_member_bytes(
                task.archive.0,
                &archive,
                kind,
                1 << 20,
                &mut |name: &str, _: Option<i64>, data: &[u8]| {
                    members.push((name.to_string(), data.to_vec()));
                },
            )
            .unwrap();
            let wanted = format!("{}{}", task.archive.2, task.changes[0].path);
            assert!(
                members
                    .iter()
                    .any(|(name, data)| *name == wanted && data == task.changes[0].post.as_bytes()),
                "{}: {:?}",
                task.name,
                members.iter().map(|m| &m.0).collect::<Vec<_>>()
            );
        }
    }
}
