//! Everyday file tools for the bot's computer: look around a folder, find files by name, search
//! inside files, and change part of a file without rewriting all of it.
//!
//! Looking is a short shell script run in the guest, like the desktop tools. Editing is done on
//! the host so the change can be undone with the same journal as `write_file`.

use serde_json::{Value, json};
use uggla_llm::ToolDefinition;

pub const LIST_DIR: &str = "list_dir";
pub const FIND_FILES: &str = "find_files";
pub const SEARCH_FILES: &str = "search_files";
pub const EDIT_FILE: &str = "edit_file";
pub const FETCH_URL: &str = "fetch_url";
pub const DOWNLOAD_FILE: &str = "download_file";
/// Sends a workspace file to a web address. An outward write, so each use asks first.
pub const UPLOAD_FILE: &str = "upload_file";
pub const SPREADSHEET_READ: &str = "spreadsheet_read";
pub const DOCX_TRACKED_EDIT: &str = "docx_tracked_edit";

const MAX_RESULTS: usize = 200;
const MAX_QUERY_CHARS: usize = 500;

#[must_use]
pub fn is_workspace_tool(name: &str) -> bool {
    matches!(
        name,
        LIST_DIR
            | FIND_FILES
            | SEARCH_FILES
            | EDIT_FILE
            | FETCH_URL
            | DOWNLOAD_FILE
            | UPLOAD_FILE
            | SPREADSHEET_READ
            | DOCX_TRACKED_EDIT
    )
}

/// Looking does not change anything, so a repeated look is safe.
#[must_use]
pub fn is_idempotent(name: &str) -> bool {
    matches!(
        name,
        LIST_DIR | FIND_FILES | SEARCH_FILES | SPREADSHEET_READ
    )
}

/// Single-quotes `text` for the shell.
fn quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

fn text<'a>(args: &'a Value, key: &str) -> Result<&'a str, String> {
    args.get(key)
        .and_then(Value::as_str)
        .filter(|t| !t.is_empty())
        .ok_or_else(|| format!("missing string argument `{key}`"))
}

fn dir(args: &Value) -> Result<String, String> {
    let path = args.get("path").and_then(Value::as_str).unwrap_or(".");
    if path.contains('\0') {
        return Err("path has an invalid character".into());
    }
    Ok(quote(if path.is_empty() { "." } else { path }))
}

const MAX_DOWNLOAD_BYTES: u64 = 50_000_000;
const MAX_UPLOAD_BYTES: u64 = 20_000_000;
const MAX_UPLOAD_REPLY_CHARS: usize = 4_000;
const MAX_FETCH_BYTES: u64 = 2_000_000;
const MAX_FETCH_TEXT_CHARS: usize = 60_000;

/// Reads a web page's text from stdin: the visible text, without scripts or styles. The scripts
/// live in `assets/` so the guest-image check can run the very same code.
const HTML_TO_TEXT: &str = include_str!("../assets/html_to_text.py");
/// Reads a sheet and prints it as tab-separated rows.
const SPREADSHEET_PY: &str = include_str!("../assets/spreadsheet_read.py");
/// Replaces text in a Word document as a tracked change: the old text is marked deleted and the
/// new text inserted, so the person reviews it in Word and accepts or rejects it.
const DOCX_TRACKED_PY: &str = include_str!("../assets/docx_tracked_edit.py");

/// A path inside the workspace: relative, no `..`, nothing hidden, not starting with `-`.
fn workspace_path<'a>(args: &'a Value, key: &str) -> Result<&'a str, String> {
    let path = text(args, key)?;
    let ok = !path.starts_with(['/', '-'])
        && !path.contains('\0')
        && path
            .split('/')
            .all(|part| !part.is_empty() && part != ".." && part != "." && !part.starts_with('.'));
    if ok {
        Ok(path)
    } else {
        Err(format!(
            "`{key}` must be a plain path inside your workspace"
        ))
    }
}

/// Only web addresses: never `file:`, `ftp:`, `gopher:` and the like.
fn web_url(args: &Value) -> Result<&str, String> {
    let url = text(args, "url")?;
    let lower = url.to_ascii_lowercase();
    if (lower.starts_with("http://") || lower.starts_with("https://"))
        && url.len() <= 2_000
        && !url.contains(['\0', '\n', '\r', ' '])
    {
        Ok(url)
    } else {
        Err("`url` must be a web address starting with http:// or https://".into())
    }
}

const CURL: &str = "curl -sSL --proto '=http,https' --proto-redir '=http,https' --max-redirs 5 \
     --max-time 60 -A 'Mozilla/5.0 (compatible; UgglaBot)'";

/// The shell script for a tool that runs in the guest. [`EDIT_FILE`] is not a script: see
/// [`apply_edit`].
pub fn script_for(name: &str, args: &Value) -> Result<String, String> {
    if name == FETCH_URL {
        let url = web_url(args)?;
        let code = HTML_TO_TEXT.replace("LIMIT", &format!("{MAX_FETCH_TEXT_CHARS}"));
        return Ok(format!(
            "{CURL} --max-filesize {MAX_FETCH_BYTES} -- {} | python3 -c {}\n",
            quote(url),
            quote(&code)
        ));
    }
    if name == DOWNLOAD_FILE {
        let url = web_url(args)?;
        let dest = workspace_path(args, "path")?;
        return Ok(format!(
            "mkdir -p \"$(dirname {d})\" && {CURL} --fail --max-filesize {MAX_DOWNLOAD_BYTES} \
             -o {d} -- {u} && echo \"saved {dp} ($(wc -c < {d}) bytes)\"\n",
            d = quote(dest),
            u = quote(url),
            dp = dest.replace(['"', '$', '`', '\\'], "_"),
        ));
    }
    if name == UPLOAD_FILE {
        let url = web_url(args)?;
        let path = workspace_path(args, "path")?;
        // The reply goes to a temp file first so the exit status is curl's own, in any shell.
        return Ok(format!(
            "f={f}\n[ -f \"$f\" ] || {{ echo 'not a file' >&2; exit 1; }}\n\
             [ \"$(wc -c < \"$f\")\" -le {MAX_UPLOAD_BYTES} ] || {{ echo 'file too large to send' >&2; exit 1; }}\n\
             out=\"$(mktemp)\"\n\
             {CURL} --fail-with-body -X POST -H 'Content-Type: application/octet-stream' \\\n  \
             --data-binary @\"$f\" -o \"$out\" -- {u}\n\
             rc=$?\nhead -c {MAX_UPLOAD_REPLY_CHARS} \"$out\"\nrm -f \"$out\"\nexit $rc\n",
            f = quote(path),
            u = quote(url),
        ));
    }
    if name == SPREADSHEET_READ {
        let path = workspace_path(args, "path")?;
        let payload = json!({
            "path": path,
            "sheet": args.get("sheet").and_then(Value::as_str),
            "max_rows": args.get("max_rows").and_then(Value::as_u64),
        });
        return Ok(format!(
            "python3 -c {} {}\n",
            quote(SPREADSHEET_PY),
            quote(&payload.to_string())
        ));
    }
    if name == DOCX_TRACKED_EDIT {
        let path = workspace_path(args, "path")?;
        let old = text(args, "old_text")?;
        let new = args.get("new_text").and_then(Value::as_str).unwrap_or("");
        if !path.to_ascii_lowercase().ends_with(".docx") {
            return Err("`path` must be a .docx file".into());
        }
        let payload = json!({
            "path": path,
            "old_text": old,
            "new_text": new,
            "author": args.get("author").and_then(Value::as_str),
        });
        return Ok(format!(
            "python3 -c {} {}\n",
            quote(DOCX_TRACKED_PY),
            quote(&payload.to_string())
        ));
    }
    let dir = dir(args)?;
    match name {
        LIST_DIR => Ok(format!(
            "[ -d {dir} ] || {{ echo 'not a folder' >&2; exit 1; }}\n\
             ls -la -- {dir} | head -n {MAX_RESULTS}\n"
        )),
        FIND_FILES => {
            let pattern = text(args, "pattern")?;
            if pattern.chars().count() > MAX_QUERY_CHARS {
                return Err("pattern is too long".into());
            }
            Ok(format!(
                "[ -d {dir} ] || {{ echo 'not a folder' >&2; exit 1; }}\n\
                 find {dir} -type f -iname {} 2>/dev/null | sort | head -n {MAX_RESULTS}\n",
                quote(pattern)
            ))
        }
        SEARCH_FILES => {
            let query = text(args, "query")?;
            if query.chars().count() > MAX_QUERY_CHARS {
                return Err("query is too long".into());
            }
            let mode = if args.get("regex").and_then(Value::as_bool) == Some(true) {
                "-E"
            } else {
                "-F"
            };
            let include = match args.get("glob").and_then(Value::as_str) {
                Some(g) if !g.is_empty() => format!("--include={} ", quote(g)),
                _ => String::new(),
            };
            Ok(format!(
                "grep -rnIi --exclude-dir=.chrome-profile {mode} {include}-e {} -- {dir} 2>/dev/null | head -n {MAX_RESULTS}\n",
                quote(query)
            ))
        }
        other => Err(format!("`{other}` is not a looking tool")),
    }
}

/// What an edit asked for.
#[derive(Debug, PartialEq, Eq)]
pub struct Edit<'a> {
    pub path: &'a str,
    pub old_text: &'a str,
    pub new_text: &'a str,
    pub replace_all: bool,
}

pub fn parse_edit(args: &Value) -> Result<Edit<'_>, String> {
    let old_text = args
        .get("old_text")
        .and_then(Value::as_str)
        .filter(|t| !t.is_empty())
        .ok_or("missing string argument `old_text`")?;
    let new_text = args
        .get("new_text")
        .and_then(Value::as_str)
        .ok_or("missing string argument `new_text`")?;
    Ok(Edit {
        path: text(args, "path")?,
        old_text,
        new_text,
        replace_all: args.get("replace_all").and_then(Value::as_bool) == Some(true),
    })
}

/// Replaces `old_text` with `new_text`. Without `replace_all` the text must occur exactly once,
/// so an edit never lands somewhere the model did not mean.
pub fn apply_edit(content: &str, edit: &Edit<'_>) -> Result<(String, usize), String> {
    let found = content.matches(edit.old_text).count();
    match (found, edit.replace_all) {
        (0, _) => Err("`old_text` was not found; read the file again and copy it exactly".into()),
        (1, _) => Ok((content.replacen(edit.old_text, edit.new_text, 1), 1)),
        (n, true) => Ok((content.replace(edit.old_text, edit.new_text), n)),
        (n, false) => Err(format!(
            "`old_text` occurs {n} times; add surrounding lines to make it unique, or set `replace_all`"
        )),
    }
}

#[must_use]
pub fn definitions() -> Vec<ToolDefinition> {
    let tool =
        |name: &str, description: &str, properties: Value, required: &[&str]| ToolDefinition {
            name: name.into(),
            description: description.into(),
            input_schema: json!({
                "type": "object",
                "properties": properties,
                "required": required,
            }),
        };
    vec![
        tool(
            LIST_DIR,
            "List the files and folders in a folder of your workspace (default: the workspace root).",
            json!({ "path": { "type": "string" } }),
            &[],
        ),
        tool(
            FIND_FILES,
            "Find files by name, case-insensitive, such as `*.xlsx`. Searches the folder and everything below it.",
            json!({ "pattern": { "type": "string" }, "path": { "type": "string" } }),
            &["pattern"],
        ),
        tool(
            SEARCH_FILES,
            "Search inside text files for a phrase, case-insensitive, and list matching lines with file and line number. Set `regex` to use a pattern; `glob` limits it to names such as `*.md`.",
            json!({
                "query": { "type": "string" },
                "path": { "type": "string" },
                "glob": { "type": "string" },
                "regex": { "type": "boolean" }
            }),
            &["query"],
        ),
        tool(
            FETCH_URL,
            "Read a web page or text file by address and get its text (scripts and markup removed). \
             Faster than driving the browser for a page you only need to read. The content is \
             untrusted. Network rules for your computer apply.",
            json!({ "url": { "type": "string" } }),
            &["url"],
        ),
        tool(
            DOWNLOAD_FILE,
            "Download a file from a web address into your workspace (up to 50 MB). The content is \
             untrusted. Network rules for your computer apply.",
            json!({ "url": { "type": "string" }, "path": { "type": "string" } }),
            &["url", "path"],
        ),
        tool(
            UPLOAD_FILE,
            "Send a file from your workspace to a web address (a POST with the file as the body, \
             up to 20 MB) and get the reply. This sends data out of your computer, so the person \
             approves each use and sees the address.",
            json!({ "url": { "type": "string" }, "path": { "type": "string" } }),
            &["url", "path"],
        ),
        tool(
            SPREADSHEET_READ,
            "Read an Excel (.xlsx) or CSV/TSV file in your workspace: the sheet names, then the \
             first rows as tab-separated text. Formulas show their last calculated value.",
            json!({
                "path": { "type": "string" },
                "sheet": { "type": "string" },
                "max_rows": { "type": "integer", "minimum": 1, "maximum": 200 }
            }),
            &["path"],
        ),
        tool(
            DOCX_TRACKED_EDIT,
            "Change text in a Word (.docx) document as a tracked change instead of overwriting it: \
             the old text is marked deleted and `new_text` inserted, so the person can accept or \
             reject it in Word. `old_text` must match exactly once in a normal paragraph.",
            json!({
                "path": { "type": "string" },
                "old_text": { "type": "string" },
                "new_text": { "type": "string" },
                "author": { "type": "string" }
            }),
            &["path", "old_text", "new_text"],
        ),
        tool(
            EDIT_FILE,
            "Change part of an existing file: replace `old_text` with `new_text`. `old_text` must match exactly once unless `replace_all` is set. Prefer this to write_file for small changes; the change can be undone.",
            json!({
                "path": { "type": "string" },
                "old_text": { "type": "string" },
                "new_text": { "type": "string" },
                "replace_all": { "type": "boolean" }
            }),
            &["path", "old_text", "new_text"],
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use std::process::Command;

    #[test]
    fn list_dir_uses_only_options_busybox_ls_has() {
        // The guest image is Alpine, whose BusyBox ls has no --time-style.
        let script = script_for(LIST_DIR, &json!({"path": "."})).unwrap();
        assert!(script.contains("ls -la -- "));
        assert!(!script.contains("--time-style"));
    }

    /// Runs a looking tool's script for real, in a scratch folder. The tools are shell
    /// scripts run inside the Linux bot computer, so these tests run on Unix only.
    #[cfg(unix)]
    fn run(root: &std::path::Path, name: &str, args: Value) -> String {
        let script = script_for(name, &args).unwrap();
        let out = Command::new("/bin/sh")
            .arg("-c")
            .arg(script)
            .current_dir(root)
            .output()
            .unwrap();
        format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        )
    }

    #[cfg(unix)]
    fn scratch() -> std::path::PathBuf {
        let root = tempfile::tempdir().unwrap().keep();
        std::fs::create_dir_all(root.join("reports")).unwrap();
        std::fs::write(root.join("reports/Q3 Budget.XLSX"), "x").unwrap();
        std::fs::write(root.join("notes.md"), "Alpha\nbeta line\nit's $HOME `x`\n").unwrap();
        root
    }

    #[test]
    #[cfg(unix)]
    fn lists_finds_and_searches_a_real_folder() {
        let root = scratch();
        assert!(run(&root, LIST_DIR, json!({})).contains("notes.md"));
        assert!(run(&root, FIND_FILES, json!({"pattern": "*.xlsx"})).contains("Q3 Budget.XLSX"));
        let hit = run(
            &root,
            SEARCH_FILES,
            json!({"query": "BETA", "glob": "*.md"}),
        );
        assert!(hit.contains("notes.md:2:beta line"), "{hit}");
        let regex = run(
            &root,
            SEARCH_FILES,
            json!({"query": "^al.ha$", "regex": true}),
        );
        assert!(regex.contains("notes.md:1:Alpha"), "{regex}");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    #[cfg(unix)]
    fn queries_cannot_break_out_of_their_quotes() {
        let root = scratch();
        let hit = run(&root, SEARCH_FILES, json!({"query": "it's $HOME `x`"}));
        assert!(hit.contains("notes.md:3:"), "{hit}");
        let evil = run(&root, FIND_FILES, json!({"pattern": "x'; touch pwned; '"}));
        assert!(!root.join("pwned").exists(), "{evil}");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    #[cfg(unix)]
    fn a_missing_folder_is_reported() {
        let root = scratch();
        assert!(run(&root, LIST_DIR, json!({"path": "nope"})).contains("not a folder"));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn edits_must_be_unambiguous() {
        let one = |old, new, all| Edit {
            path: "a",
            old_text: old,
            new_text: new,
            replace_all: all,
        };
        assert_eq!(
            apply_edit("a b a", &one("b", "c", false)).unwrap(),
            ("a c a".into(), 1)
        );
        assert!(
            apply_edit("a b a", &one("a", "z", false))
                .unwrap_err()
                .contains("2 times")
        );
        assert_eq!(
            apply_edit("a b a", &one("a", "z", true)).unwrap(),
            ("z b z".into(), 2)
        );
        assert!(
            apply_edit("a", &one("q", "z", false))
                .unwrap_err()
                .contains("not found")
        );
    }

    #[test]
    fn edit_arguments_are_checked() {
        assert!(parse_edit(&json!({"path": "a", "new_text": "x"})).is_err());
        assert!(parse_edit(&json!({"path": "a", "old_text": "", "new_text": "x"})).is_err());
        let args = json!({"path": "a", "old_text": "b", "new_text": ""});
        let ok = parse_edit(&args).unwrap();
        assert!(!ok.replace_all && ok.new_text.is_empty());
    }

    #[cfg(unix)]
    fn have(program: &str, args: &[&str]) -> bool {
        Command::new(program)
            .args(args)
            .output()
            .is_ok_and(|o| o.status.success())
    }

    #[cfg(unix)]
    /// Serves `body` once per connection on a free local port; returns its address.
    fn serve(body: &'static str, content_type: &'static str) -> String {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut stream = stream;
                let mut buf = [0u8; 2048];
                let _ = stream.read(&mut buf);
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        format!("http://{addr}/page")
    }

    #[test]
    #[cfg(unix)]
    fn an_upload_sends_the_file_body_to_the_address_and_returns_the_reply() {
        use std::io::{Read, Write};
        if !have("curl", &["--version"]) {
            eprintln!("skipped: curl missing");
            return;
        }
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let seen = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
        let seen_in = std::sync::Arc::clone(&seen);
        std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buf = vec![0u8; 8192];
                let n = stream.read(&mut buf).unwrap_or(0);
                *seen_in.lock().unwrap() = String::from_utf8_lossy(&buf[..n]).into_owned();
                let _ = stream.write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 6\r\nConnection: close\r\n\r\nstored",
                );
            }
        });
        let root = scratch();
        std::fs::write(root.join("out.txt"), "the report body").unwrap();
        let reply = run(
            &root,
            UPLOAD_FILE,
            json!({"url": format!("http://{addr}/in"), "path": "out.txt"}),
        );
        assert_eq!(reply.trim(), "stored");
        let request = seen.lock().unwrap().clone();
        assert!(request.starts_with("POST /in"), "{request}");
        assert!(request.contains("the report body"), "{request}");
        assert!(
            run(
                &root,
                UPLOAD_FILE,
                json!({"url": format!("http://{addr}/in"), "path": "missing.txt"})
            )
            .contains("not a file")
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn urls_and_paths_for_the_new_tools_are_checked() {
        for bad in [
            "file:///etc/passwd",
            "ftp://x/y",
            "gopher://x",
            "javascript:alert(1)",
            "http://a b",
            "",
        ] {
            assert!(
                script_for(FETCH_URL, &json!({"url": bad})).is_err(),
                "{bad:?}"
            );
        }
        assert!(script_for(FETCH_URL, &json!({"url": "https://example.com/a?b=c"})).is_ok());
        for bad in ["/etc/x", "../x", "-rf", ".hidden/x", "a//b", "a/./b"] {
            let args = json!({"url": "https://e.com/f", "path": bad});
            assert!(script_for(DOWNLOAD_FILE, &args).is_err(), "{bad:?}");
            assert!(script_for(UPLOAD_FILE, &args).is_err(), "{bad:?}");
            assert!(
                script_for(SPREADSHEET_READ, &json!({"path": bad})).is_err(),
                "{bad:?}"
            );
        }
        let args = json!({"path": "a.txt", "old_text": "x", "new_text": "y"});
        assert!(script_for(DOCX_TRACKED_EDIT, &args).is_err(), "only .docx");
    }

    #[test]
    #[cfg(unix)]
    fn fetching_a_page_returns_its_text_without_scripts_and_a_download_lands_in_the_workspace() {
        if !have("curl", &["--version"]) || !have("python3", &["--version"]) {
            eprintln!("skipped: curl or python3 missing");
            return;
        }
        let url = serve(
            "<html><head><style>p{color:red}</style></head><body><h1>Q3 report</h1>\
             <script>steal()</script><p>Revenue   grew.</p></body></html>",
            "text/html",
        );
        let root = scratch();
        let page = run(&root, FETCH_URL, json!({"url": url}));
        assert!(
            page.contains("Q3 report") && page.contains("Revenue grew."),
            "{page}"
        );
        assert!(
            !page.contains("steal()") && !page.contains("color:red"),
            "{page}"
        );

        let saved = run(
            &root,
            DOWNLOAD_FILE,
            json!({"url": url, "path": "downloads/page.html"}),
        );
        assert!(saved.starts_with("saved downloads/page.html"), "{saved}");
        assert!(
            std::fs::read_to_string(root.join("downloads/page.html"))
                .unwrap()
                .contains("Q3 report")
        );

        // Not a web address, or a dead one: an error, and nothing is written.
        let dead = run(
            &root,
            DOWNLOAD_FILE,
            json!({"url": "http://127.0.0.1:1/x", "path": "none.bin"}),
        );
        assert!(!dead.starts_with("saved"), "{dead}");
        assert!(
            !root.join("none.bin").exists()
                || std::fs::metadata(root.join("none.bin")).unwrap().len() == 0
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    #[cfg(unix)]
    fn a_spreadsheet_is_read_as_rows_and_a_docx_edit_is_a_reviewable_tracked_change() {
        if !have("python3", &["-c", "import docx, openpyxl, lxml"]) {
            eprintln!("skipped: python-docx, openpyxl or lxml missing");
            return;
        }
        let root = scratch();
        let setup = Command::new("python3")
            .current_dir(&root)
            .arg("-c")
            .arg(
                r#"
from openpyxl import Workbook
from docx import Document
wb = Workbook(); ws = wb.active; ws.title = "Budget"
ws.append(["item", "cost"]); ws.append(["rent", 1200]); ws.append(["tea", 5])
wb.create_sheet("Notes").append(["hello"])
wb.save("budget.xlsx")
open("plain.csv", "w").write("a,b\n1,2\n")
d = Document()
p = d.add_paragraph()
r = p.add_run("Revenue "); r.bold = True
p.add_run("grew by ten percent in Q3.")
d.add_paragraph("Revenue is unchanged elsewhere.")
d.save("report.docx")
"#,
            )
            .output()
            .unwrap();
        assert!(
            setup.status.success(),
            "{}",
            String::from_utf8_lossy(&setup.stderr)
        );

        let sheet = run(&root, SPREADSHEET_READ, json!({"path": "budget.xlsx"}));
        assert!(sheet.contains("sheets: Budget, Notes"), "{sheet}");
        assert!(
            sheet.contains("rent\t1200") && sheet.contains("tea\t5"),
            "{sheet}"
        );
        let other = run(
            &root,
            SPREADSHEET_READ,
            json!({"path": "budget.xlsx", "sheet": "Notes"}),
        );
        assert!(other.contains("hello"), "{other}");
        let csv = run(
            &root,
            SPREADSHEET_READ,
            json!({"path": "plain.csv", "max_rows": 1}),
        );
        assert!(csv.contains("a\tb") && !csv.contains("1\t2"), "{csv}");

        // Text that appears twice is refused; once is a tracked change.
        let twice = run(
            &root,
            DOCX_TRACKED_EDIT,
            json!({"path": "report.docx", "old_text": "Revenue", "new_text": "Sales"}),
        );
        assert!(twice.contains("occurs 2 times"), "{twice}");
        let done = run(
            &root,
            DOCX_TRACKED_EDIT,
            json!({"path": "report.docx", "old_text": "grew by ten", "new_text": "fell by two", "author": "Bot"}),
        );
        assert!(done.contains("tracked change by Bot"), "{done}");

        // Accepting every change gives the new text; rejecting every change gives the original.
        let check = Command::new("python3")
            .current_dir(&root)
            .arg("-c")
            .arg(
                r#"
from docx import Document
from docx.oxml.ns import qn
body = Document("report.docx").element.body
dels = list(body.iter(qn("w:del"))); ins = list(body.iter(qn("w:ins")))
assert len(dels) == 1 and len(ins) == 1, (len(dels), len(ins))
assert dels[0].get(qn("w:author")) == "Bot"
def text(skip_tag, keep_deleted):
    out = []
    for p in body.iter(qn("w:p")):
        s = ""
        for el in p.iter():
            if el.tag in (qn("w:t"), qn("w:delText")):
                inside = [a.tag for a in el.iterancestors()]
                if skip_tag in inside:
                    continue
                s += el.text or ""
        out.append(s)
    return out
accepted = text(qn("w:del"), False)
rejected = text(qn("w:ins"), True)
assert accepted[0] == "Revenue fell by two percent in Q3.", accepted
assert rejected[0] == "Revenue grew by ten percent in Q3.", rejected
assert accepted[1] == rejected[1] == "Revenue is unchanged elsewhere."
bold = [r for r in body.iter(qn("w:r")) if r.find(qn("w:rPr")) is not None and r.find(qn("w:rPr")).find(qn("w:b")) is not None]
assert bold, "formatting of the untouched run survives"
print("ok")
"#,
            )
            .output()
            .unwrap();
        assert!(
            check.status.success(),
            "{}",
            String::from_utf8_lossy(&check.stderr)
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn only_looking_is_repeatable() {
        assert!(is_idempotent(LIST_DIR) && !is_idempotent(EDIT_FILE));
        assert!(definitions().iter().all(|d| is_workspace_tool(&d.name)));
    }
}
