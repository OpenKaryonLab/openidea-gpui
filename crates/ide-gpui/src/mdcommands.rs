//! Run icons in Markdown files: on a shell code block's opening fence the block runs in a new terminal tab, and a line of
//! any code block runs on its own when it is a command the IDE knows. The gutter part is in `decor.rs`.

use crate::actions::line_start;
use crate::locale;
use ide_core::settings::MarkdownCommandDirectory;
use ide_run::RunConfig;
use regex::Regex;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use tree_sitter::Node;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Command {
    /// The whole block, or one of its lines.
    pub block: bool,
    /// The row of the opening fence or of the line.
    pub row: usize,
    pub lines: Vec<String>,
}

/// How a command runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Launch {
    /// The lines, typed into a new terminal tab in `dir`.
    Terminal { lines: Vec<String>, dir: PathBuf },
    /// A line the IDE knows, in the Run window.
    Line(String),
}

pub fn is_markdown(path: &Path) -> bool {
    path.extension().is_some_and(|e| e.eq_ignore_ascii_case("md") || e.eq_ignore_ascii_case("markdown"))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BuildTool {
    Maven,
    Gradle,
}

/// The build tool `line` calls and what it passes to it; `mvnd` is left to the shell.
pub fn tool_line(line: &str) -> Option<(BuildTool, &str)> {
    static CALL: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)^(?:\.[/\\])?(?:(mvnw?(?:\.cmd)?)|gradlew?(?:\.bat)?)(?:\s+|$)").unwrap());
    let found = CALL.captures(line)?;
    let tool = if found.get(1).is_some() { BuildTool::Maven } else { BuildTool::Gradle };
    Some((tool, line[found[0].len()..].trim()))
}

/// The command lines the IDE runs itself in a project: the names of its run configurations and the calls of its build
/// tools.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Known {
    names: Vec<String>,
    maven: bool,
    gradle: bool,
}

impl Known {
    pub fn new(root: Option<&Path>, configs: &[RunConfig]) -> Self {
        let has = |files: &[&str]| root.is_some_and(|r| files.iter().any(|f| r.join(f).is_file()));
        Self {
            names: configs.iter().map(|c| c.name.clone()).collect(),
            maven: has(&["pom.xml"]),
            gradle: has(&["build.gradle", "build.gradle.kts", "settings.gradle", "settings.gradle.kts"]),
        }
    }

    pub fn accepts(&self, line: &str) -> bool {
        self.names.iter().any(|n| n == line.trim())
            || match tool_line(line) {
                Some((BuildTool::Maven, _)) => self.maven,
                Some((BuildTool::Gradle, _)) => self.gradle,
                None => false,
            }
    }
}

/// The menu of `command` in `file`: a block runs in the folder `choice` names, and offers both when nothing was chosen
/// and they differ.
pub fn menu(
    command: Command,
    file: &Path,
    root: &Path,
    choice: Option<MarkdownCommandDirectory>,
) -> Vec<(String, Launch)> {
    let Command { block, mut lines, .. } = command;
    if !block {
        let line = lines.swap_remove(0);
        return vec![(locale::message("Run '{line}'", "line", &line), Launch::Line(line))];
    }
    let folder = file.parent().unwrap_or(root);
    let run = |dir: &Path| Launch::Terminal { lines: lines.clone(), dir: dir.to_owned() };
    let only = match choice {
        Some(MarkdownCommandDirectory::File) => Some(folder),
        Some(MarkdownCommandDirectory::Project) => Some(root),
        None => (folder == root).then_some(root),
    };
    if let Some(dir) = only {
        return vec![(locale::text("Run in Terminal").to_string(), run(dir))];
    }
    let shown = folder.strip_prefix(root).unwrap_or(folder).display().to_string();
    vec![
        (locale::text("Run from Project Root Directory").to_string(), run(root)),
        (locale::message("Run from Parent Directory of Current File ({shown})", "shown", &shown), run(folder)),
    ]
}

fn is_blank(c: u8) -> bool {
    matches!(c, b' ' | b'\t')
}

/// `line` without a trailing `# comment` outside quotes.
fn strip_comment(line: &str) -> &str {
    let (mut single, mut double, mut before) = (false, false, None::<char>);
    for (i, c) in line.char_indices() {
        match c {
            '\'' if !double => single = !single,
            '"' if !single => double = !double,
            '#' if !single && !double && before.is_none_or(char::is_whitespace) => return line[..i].trim_end(),
            _ => {}
        }
        before = Some(c);
    }
    line
}

/// The rest of a line with a `$` prompt; `$HOME`, `${x}` and `$(x)` start the command itself.
fn after_prompt(line: &str) -> Option<&str> {
    let rest = line.trim_start().strip_prefix('$')?;
    (rest.is_empty() || rest.starts_with(char::is_whitespace)).then_some(rest)
}

/// The index of the line that ends the here-document `command`, at `index`, starts (`<<EOF`, `<<-EOF`, `<<'EOF'`).
fn heredoc_end(lines: &[String], index: usize, command: &str) -> Option<usize> {
    static HEREDOC: LazyLock<Regex> = LazyLock::new(|| {
        // `<<<` is a here-string.
        Regex::new(r#"(?:^|[^<])<<(-?)[ \t]*(?:'([A-Za-z_][\w.-]*)'|"([A-Za-z_][\w.-]*)"|([A-Za-z_][\w.-]*))"#).unwrap()
    });
    let found = HEREDOC.captures(command)?;
    let word = found.iter().skip(2).flatten().next()?.as_str();
    let tabs = !found[1].is_empty();
    let ends = |l: &String| if tabs { l.trim_start_matches('\t') == word } else { l == word };
    lines.iter().skip(index + 1).position(ends).map(|i| index + 1 + i)
}

/// Shell lines without prompts, comments and empty lines. The text of a here-document is input: it stays as written,
/// but for leading tabs, which the shell of the terminal would take for a request to complete.
fn commands(lines: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let command = strip_comment(after_prompt(&lines[i]).unwrap_or(&lines[i])).trim();
        if !command.is_empty() {
            out.push(command.to_owned());
            if let Some(end) = heredoc_end(lines, i, command) {
                out.extend(lines[i + 1..=end].iter().map(|l| l.trim_start_matches('\t').to_owned()));
                i = end;
            }
        }
        i += 1;
    }
    out
}

/// The commands of a `console` block, a recorded session: where they have a `$` prompt, the other lines are what they
/// printed. A command goes on after a trailing backslash (the next line may have a `>` prompt) and through its
/// here-document.
fn session(lines: &[String]) -> Vec<String> {
    if !lines.iter().any(|l| after_prompt(l).is_some()) {
        return lines.to_vec();
    }
    let mut out = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        if after_prompt(&lines[i]).is_some() {
            out.push(lines[i].clone());
            if let Some(end) = heredoc_end(lines, i, strip_comment(&lines[i])) {
                out.extend_from_slice(&lines[i + 1..=end]);
                i = end;
            } else {
                while lines[i].ends_with('\\') && i + 1 < lines.len() {
                    i += 1;
                    let line = lines[i].strip_prefix('>').map(|l| l.strip_prefix(' ').unwrap_or(l));
                    out.push(line.unwrap_or(&lines[i]).to_owned());
                }
            }
        }
        i += 1;
    }
    out
}

/// The column of `at` within the innermost quote on its line; a tab goes to the next multiple of 4.
fn column(text: &str, at: usize) -> usize {
    let start = line_start(text, at);
    let (mut column, mut quote) = (0, 0);
    for (i, c) in text[start..at].char_indices() {
        column += if c == '\t' { 4 - column % 4 } else { 1 };
        if c == '>' {
            // The space after the marker belongs to it.
            quote = column + usize::from(text.as_bytes().get(start + i + 1).is_some_and(|c| is_blank(*c)));
        }
    }
    column.saturating_sub(quote)
}

/// The lines of a code block without quote markers and what indents them up to the fence's column. A tab that goes past
/// that column stays: the here-documents of `<<-` need theirs.
fn fenced_lines(text: &str, block: Node) -> Vec<String> {
    let mut cursor = block.walk();
    let children: Vec<Node> = block.children(&mut cursor).collect();
    let Some(fence) = children.iter().find(|n| n.kind() == "fenced_code_block_delimiter") else { return Vec::new() };
    let Some(content) = children.iter().find(|n| n.kind() == "code_fence_content") else { return Vec::new() };
    let fence_at = fence.start_byte();
    let fence_at = fence_at + text[fence_at..].len() - text[fence_at..].trim_start_matches([' ', '\t']).len();
    let fence = column(text, fence_at);
    let mut cursor = block.walk();
    let mut markers: Vec<Node> = content.children(&mut cursor).chain(children.iter().copied()).collect();
    markers.retain(|n| n.kind() == "block_continuation");
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut at = line_start(text, content.start_byte());
    let closing = children.iter().filter(|n| n.kind() == "fenced_code_block_delimiter").nth(1);
    let to = closing.map_or(content.end_byte(), |n| line_start(text, n.start_byte()));
    while at < to {
        let end = text[at..].find('\n').map_or(text.len(), |i| at + i);
        let marker = markers.iter().filter(|m| (at..=end).contains(&m.start_byte())).map(|m| m.end_byte()).max();
        let mut from = marker.unwrap_or(at).clamp(at, end);
        while from < end && is_blank(bytes[from]) && column(text, from + 1) <= fence {
            from += 1;
        }
        while from > at && is_blank(bytes[from - 1]) && column(text, from) > fence {
            from -= 1;
        }
        out.push(text[from..end].trim_end_matches('\r').to_owned());
        at = end + 1;
    }
    out
}

/// The language of an info string: `bash`, `bash{1,3}` or Pandoc's `{.bash .numberLines}`.
fn language(info: &str) -> String {
    let info = info.trim();
    let name = match info.strip_prefix('{') {
        Some(list) => list.split('}').next().unwrap_or("").split_whitespace().find_map(|w| w.strip_prefix('.')),
        None => info.split(|c: char| c.is_whitespace() || matches!(c, '{' | '}')).next(),
    };
    name.unwrap_or("").to_lowercase()
}

/// The places of a Markdown text that run: shell code blocks, and the lines of code blocks that `known` takes for
/// commands.
pub fn find(text: &str, known: &dyn Fn(&str) -> bool) -> Vec<Command> {
    // The grammar needs a line break after a closing fence.
    let text = format!("{text}\n");
    crate::smartkeys::parsed("markdown", &text, |root| Some(in_tree(&text, root, known))).unwrap_or_default()
}

fn in_tree(text: &str, root: Node, known: &dyn Fn(&str) -> bool) -> Vec<Command> {
    let mut blocks = Vec::new();
    let mut cursor = root.walk();
    'walk: loop {
        let node = cursor.node();
        if node.kind() == "fenced_code_block" {
            blocks.push(node);
        } else if node.kind() != "inline" && cursor.goto_first_child() {
            continue;
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                break 'walk;
            }
        }
    }
    let mut out = Vec::new();
    for block in blocks {
        let info = (0..block.child_count() as u32).filter_map(|i| block.child(i)).find(|n| n.kind() == "info_string");
        let language = info.map(|n| language(&text[n.byte_range()])).unwrap_or_default();
        let row = block.start_position().row;
        let body = fenced_lines(text, block);
        let lines = match language.as_str() {
            "sh" | "bash" | "zsh" | "shell" | "shellscript" | "shell-script" => commands(&body),
            "console" => commands(&session(&body)),
            "powershell" | "pwsh" | "ps1" => body.iter().filter(|l| !l.trim().is_empty()).cloned().collect(),
            _ => Vec::new(),
        };
        if !lines.is_empty() {
            out.push(Command { block: true, row, lines });
        }
        for (i, line) in body.iter().enumerate() {
            let lines = commands(std::slice::from_ref(line));
            if lines.first().is_some_and(|l| known(l)) {
                out.push(Command { block: false, row: row + 1 + i, lines });
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{BuildTool, Command, Known, Launch, MarkdownCommandDirectory, commands, find, menu, tool_line};
    use std::path::Path;

    fn found(text: &str) -> Vec<Command> {
        let known = |line: &str| line.starts_with("mvn ") || line.starts_with("./gradlew ");
        find(text, &known)
    }

    fn command(block: bool, row: usize, lines: &[&str]) -> Command {
        Command { block, row, lines: strings(lines) }
    }

    fn strings(lines: &[&str]) -> Vec<String> {
        lines.iter().map(|l| (*l).to_owned()).collect()
    }

    /// The commands of the first block.
    fn run(text: &str) -> Vec<String> {
        found(text).into_iter().next().map(|c| c.lines).unwrap_or_default()
    }

    #[test]
    fn shell_blocks_run_from_their_fence_and_known_commands_from_their_line() {
        let text = "## Setup\n```shell\n$ mise install   # tools\n\nmvn test\n```\n```java\nmvn a known line\n```\n~~~text\n\
                    ./gradlew build\n~~~\n";
        assert_eq!(
            found(text),
            [
                command(true, 1, &["mise install", "mvn test"]),
                command(false, 4, &["mvn test"]),
                command(false, 7, &["mvn a known line"]),
                command(false, 10, &["./gradlew build"]),
            ]
        );
        for text in ["```bash\n# only a comment\n```", "```python\nprint(1)\n```", "```php\n$mvn = new Maven();\n```"] {
            assert_eq!(found(text), []);
        }
        for text in
            ["text\n\n    ```sh\n    ls\n    ```", "- a\n\n      ```sh\n      ls\n      ```", "```sh ls```\n\ntext"]
        {
            assert_eq!(found(text), []);
        }
        assert_eq!(run("````sh\nls\n```\npwd\n````"), ["ls", "```", "pwd"]);
        assert_eq!(run("```powershell\n$env:X = 1 # keep\n```"), ["$env:X = 1 # keep"]);
        assert_eq!(found("```text\n$ mvn test\n```"), [command(false, 1, &["mvn test"])]);
    }

    #[test]
    fn prompts_and_comments_are_left_out_of_a_command() {
        let of = |lines: &[&str]| commands(&strings(lines));
        assert_eq!(of(&["echo \"a # b\" # note", "$ git log #x", "#!/bin/sh"]), ["echo \"a # b\"", "git log"]);
        let written = ["$JAVA_HOME/bin/java -version", "${CC:-cc} main.c", "$(npm bin)/eslint .", "$'./a b'"];
        assert_eq!(of(&written), written);
        assert_eq!(of(&["$ $EDITOR a", "$\tls", "  $ pwd", "$", "$ # note"]), ["$EDITOR a", "ls", "pwd"]);
        assert_eq!(
            of(&["cat <<-'END' > a.py", "\tif x:", "\t  # y", "\tEND", " ls"]),
            ["cat <<-'END' > a.py", "if x:", "  # y", "END", "ls"]
        );
        assert_eq!(of(&["cat <<<EOF", "  ls # a", "EOF"]), ["cat <<<EOF", "ls", "EOF"]);
        assert_eq!(of(&["echo $((x << n))", "  ls # a"]), ["echo $((x << n))", "ls"]);
    }

    #[test]
    fn a_console_block_runs_its_commands_and_not_what_they_printed() {
        for (body, expected) in [
            (
                "$ git status\nOn branch main\n\n$ npm run build\n> app@1.0.0 build",
                &["git status", "npm run build"][..],
            ),
            ("$ docker run \\\n>   --rm \\\n  alpine true\nPulling", &["docker run \\", "--rm \\", "alpine true"]),
            ("$ cat <<EOF\n  a: 1\nEOF\n  a: 1", &["cat <<EOF", "  a: 1", "EOF"]),
            ("mise install\nls", &["mise install", "ls"]),
        ] {
            assert_eq!(run(&format!("```console\n{body}\n```")), expected);
        }
    }

    #[test]
    fn blocks_of_list_items_and_quotes_lose_what_the_item_or_quote_adds() {
        for (text, row, expected) in [
            ("10. Build\n\n    ```bash\n    cd a\n\n      ls\n    ```\n11. Done", 2, &["cd a", "ls"][..]),
            ("- a\n  - b\n    - ```sh\n      ls\n      ```\n  - c", 2, &["ls"]),
            ("-\ta\n\n\t```sh\n\tls\n\t```", 2, &["ls"]),
            ("> ```bash\n> cd a\n>\n>pwd\n> ```\n> text", 0, &["cd a", "pwd"]),
            ("> - a\n>   > ~~~sh\n>   > ls\n>   > ~~~", 1, &["ls"]),
            ("- ```sh\n  > out.txt\n  ```", 0, &["> out.txt"]),
            ("- ```sh\n  ls\n\ntext", 0, &["ls"]),
            (
                "- a\n\n  ```sh\n  cat <<-EOF\n\tk:\n\t  v: 1\n\tEOF\n  ls\n  ```",
                2,
                &["cat <<-EOF", "k:", "  v: 1", "EOF", "ls"],
            ),
        ] {
            assert_eq!(found(text), [command(true, row, expected)], "{text}");
        }
        let script = ["cat <<EOF", "a:", "  b: 1", "EOF", "ls"];
        for (first, rest) in [
            ("1. ", "   "),
            ("- a\n\n    ", "    "),
            ("> ", "> "),
            ("> - ", ">   "),
            ("-\t", "    "),
            ("1.\t", "\t"),
            ("- a\n\n\t", "    "),
            ("- a\n\n\t", "\t"),
            ("- a\n\n    ", "\t"),
            ("> \t", "> \t"),
            (">\t", ">\t"),
            (">", "> "),
            ("  > ", "> "),
            ("- a\n\n   ", "   "),
            (">   ", ">   "),
            ("- > a\n  >\n  >  ", "  >  "),
        ] {
            let body: String = script.iter().map(|l| format!("{rest}{l}\n")).collect();
            assert_eq!(run(&format!("{first}```sh\n{body}{rest}```")), script, "{first:?} {rest:?}");
        }
    }

    #[test]
    fn the_language_of_a_fence_is_read_among_its_attributes() {
        let runs = |info: &str| found(&format!("```{info}\nls\n```")).len() == 1;
        for info in ["bash{1}", "bash {1,3}", "{.bash}", "{ .bash }", "{.bash .numberLines}", "{#setup .bash}", "Bash"]
        {
            assert!(runs(info), "{info}");
        }
        for info in ["", "{1}", "{#bash}", "{.python .bash}", "python{bash}", "bashful"] {
            assert!(!runs(info), "{info}");
        }
    }

    #[test]
    fn build_tools_are_known_only_in_their_projects() {
        assert_eq!(tool_line("./gradlew build --info"), Some((BuildTool::Gradle, "build --info")));
        assert_eq!(tool_line("mvn"), Some((BuildTool::Maven, "")));
        assert_eq!(tool_line("mvnd clean"), None);
        let dir = std::env::temp_dir().join(format!("mdcommands-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("pom.xml"), "").unwrap();
        let known = Known::new(Some(&dir), &[crate::runany::shell_config("npm test", &dir)]);
        std::fs::remove_dir_all(&dir).unwrap();
        let lines = ["mvn clean", "npm test", "./gradlew build", "ls"];
        assert_eq!(lines.map(|l| known.accepts(l)), [true, true, false, false]);
    }

    #[test]
    fn a_block_asks_for_the_folder_when_two_are_possible() {
        let block = Command { block: true, row: 0, lines: vec!["ls".into()] };
        let rows = |file: &str, choice| {
            let rows = menu(block.clone(), Path::new(file), Path::new("/p"), choice);
            rows.into_iter()
                .map(|(label, launch)| match launch {
                    Launch::Terminal { dir, .. } => format!("{label}: {}", dir.display()),
                    Launch::Line(line) => line,
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(rows("/p/a.md", None), ["Run in Terminal: /p"]);
        assert_eq!(
            rows("/p/docs/a.md", None),
            ["Run from Project Root Directory: /p", "Run from Parent Directory of Current File (docs): /p/docs"]
        );
        assert_eq!(rows("/p/docs/a.md", Some(MarkdownCommandDirectory::File)), ["Run in Terminal: /p/docs"]);
        assert_eq!(rows("/p/docs/a.md", Some(MarkdownCommandDirectory::Project)), ["Run in Terminal: /p"]);
    }
}
