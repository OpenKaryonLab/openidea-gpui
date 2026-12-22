//! Build › Generate Compilation Database for a Makefile project, as CLion's Makefile project
//! import: clangd reads the compiler options of every file from `compile_commands.json`.
//! `bear` or `compiledb` record the real build; without them the commands `make -Bnwk` would
//! run (every target, without running them, going on past errors) are read as the database.

use super::parse::{DirectoryChange, directory_change};
use super::{MAKEFILES, normalize};
use crate::process::{self, Stream};
use ide_core::{CancellationToken, IdeError, IdeResult};
use serde::{Deserialize, Serialize};
use specta::Type;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub const FILE: &str = "compile_commands.json";

/// What wrote the database.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum CompileDatabaseRecorder {
    Bear,
    Compiledb,
    /// The IDE, from `make -Bnwk`.
    Make,
}

#[derive(Clone, Debug, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct CompileDatabase {
    pub path: PathBuf,
    /// Its entries: one per compiled source.
    pub entries: u32,
    pub recorder: CompileDatabaseRecorder,
}

#[derive(Debug, PartialEq, Serialize)]
pub struct Entry {
    pub directory: String,
    pub arguments: Vec<String>,
    pub file: String,
}

/// Writes `compile_commands.json` into `dir`, the folder of a Makefile, with the first of
/// `bear`, `compiledb` and the IDE's own reading of `make -Bnwk` that is installed. Each line
/// of the tool's output goes to `on_line`, with whether it is on stderr.
pub fn generate(
    dir: &Path,
    env: &BTreeMap<String, String>,
    cancel: &CancellationToken,
    mut on_line: impl FnMut(&str, bool),
) -> IdeResult<CompileDatabase> {
    if !MAKEFILES.iter().any(|m| dir.join(m).is_file()) {
        return Err(IdeError::not_found(format!("{} has no Makefile", dir.display())));
    }
    let path = dir.join(FILE);
    let installed = |name: &str| process::program_path(name, env, dir).is_absolute();
    let (recorder, program, args): (_, _, &[&str]) = if installed("bear") {
        (CompileDatabaseRecorder::Bear, "bear", &["--", "make", "-B", "-k"])
    } else if installed("compiledb") {
        (CompileDatabaseRecorder::Compiledb, "compiledb", &["make", "-B", "-k"])
    } else {
        (CompileDatabaseRecorder::Make, "make", &["-B", "-n", "-w", "-k"])
    };
    let args: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
    let mut printed = Vec::new();
    let out = process::run(program, &args, dir, env, cancel, |stream, line| {
        if recorder == CompileDatabaseRecorder::Make && stream == Stream::Stdout {
            printed.push(line.to_owned());
        }
        on_line(line, stream == Stream::Stderr);
    })?;
    let entries = match recorder {
        CompileDatabaseRecorder::Make => {
            let entries = from_make_output(&printed, dir);
            if entries.is_empty() && !out.success {
                return Err(IdeError::invalid(format!("make -n failed: {}", crate::sync::error_summary(&out))));
            }
            let json = serde_json::to_string_pretty(&entries).map_err(|e| IdeError::internal(e.to_string()))?;
            std::fs::write(&path, json + "\n")?;
            entries.len()
        }
        // Both write the file even when a target fails (`-k` builds the rest).
        _ => {
            let text = std::fs::read_to_string(&path).map_err(|_| {
                IdeError::invalid(format!("{program} wrote no {FILE}: {}", crate::sync::error_summary(&out)))
            })?;
            serde_json::from_str::<Vec<serde_json::Value>>(&text).map(|v| v.len()).unwrap_or_default()
        }
    };
    Ok(CompileDatabase { path, entries: entries as u32, recorder })
}

/// The compilations among the commands `make -n -w` printed in `dir`: the directory each runs
/// in follows make's `Entering directory` lines and the command line's own `cd`.
pub fn from_make_output(lines: &[String], dir: &Path) -> Vec<Entry> {
    let mut entries = Vec::new();
    let mut dirs = vec![dir.to_path_buf()];
    let mut joined = String::new();
    for line in lines {
        if let Some(head) = line.strip_suffix('\\') {
            joined.push_str(head);
            joined.push(' ');
            continue;
        }
        joined.push_str(line);
        let line = std::mem::take(&mut joined);
        match directory_change(&line) {
            Some(DirectoryChange::Enter(d)) => {
                let base = dirs.last().cloned().unwrap_or_else(|| dir.to_path_buf());
                dirs.push(normalize(&base.join(d)));
                continue;
            }
            Some(DirectoryChange::Leave) => {
                if dirs.len() > 1 {
                    dirs.pop();
                }
                continue;
            }
            None => {}
        }
        let mut cwd = dirs.last().cloned().unwrap_or_else(|| dir.to_path_buf());
        for command in commands(&line) {
            let mut argv = command.as_slice();
            // `VAR=value cc …`, and wrappers that run the compiler.
            while let Some((first, rest)) = argv.split_first() {
                let assignment = first.split_once('=').is_some_and(|(name, _)| is_name(name));
                if assignment || matches!(file_name(first), "ccache" | "sccache" | "distcc" | "env" | "time") {
                    argv = rest;
                } else {
                    break;
                }
            }
            match argv {
                [cd, to] if cd == "cd" => cwd = normalize(&cwd.join(to)),
                [compiler, ..] if is_compiler(compiler) && argv.iter().any(|a| a == "-c") => {
                    for file in sources(argv) {
                        entries.push(Entry {
                            directory: cwd.to_string_lossy().into_owned(),
                            arguments: argv.to_vec(),
                            file: normalize(&cwd.join(file)).to_string_lossy().into_owned(),
                        });
                    }
                }
                _ => {}
            }
        }
    }
    entries
}

fn is_name(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn file_name(arg: &str) -> &str {
    arg.rsplit('/').next().unwrap_or(arg)
}

/// `cc`, `gcc`, `g++`, `clang`, `clang++`, `c++`, with a target prefix (`x86_64-linux-gnu-gcc`)
/// or a version suffix (`gcc-13`, `clang++-18`).
fn is_compiler(arg: &str) -> bool {
    let name = file_name(arg);
    let name = name
        .rsplit_once('-')
        .filter(|(_, v)| v.chars().all(|c| c.is_ascii_digit() || c == '.'))
        .map_or(name, |(n, _)| n);
    let name = name.rsplit('-').next().unwrap_or(name);
    matches!(name, "cc" | "c++" | "gcc" | "g++" | "clang" | "clang++")
}

const SOURCE_EXTENSIONS: &[&str] = &["c", "cc", "cpp", "cxx", "c++", "C", "m", "mm", "cu"];

/// The source files a compiler command compiles (not the value of an option such as `-o`).
fn sources(argv: &[String]) -> Vec<&str> {
    let mut out = Vec::new();
    let mut skip = false;
    for arg in &argv[1..] {
        if std::mem::take(&mut skip) {
            continue;
        }
        if matches!(
            arg.as_str(),
            "-o" | "-MF" | "-MT" | "-MQ" | "-include" | "-imacros" | "-x" | "-I" | "-D" | "-isystem"
        ) {
            skip = true;
            continue;
        }
        let source = !arg.starts_with('-')
            && Path::new(arg).extension().is_some_and(|e| SOURCE_EXTENSIONS.contains(&e.to_string_lossy().as_ref()));
        if source {
            out.push(arg.as_str());
        }
    }
    out
}

/// The simple commands of a shell line, split at `&&`, `||`, `;` and `|` outside quotes, each
/// split into words with the quotes removed.
fn commands(line: &str) -> Vec<Vec<String>> {
    let mut commands = Vec::new();
    let mut words: Vec<String> = Vec::new();
    let mut word = String::new();
    let mut in_word = false;
    let mut chars = line.chars().peekable();
    let end_word = |word: &mut String, in_word: &mut bool, words: &mut Vec<String>| {
        if std::mem::take(in_word) {
            words.push(std::mem::take(word));
        }
    };
    while let Some(c) = chars.next() {
        match c {
            '\'' => {
                in_word = true;
                for c in chars.by_ref() {
                    if c == '\'' {
                        break;
                    }
                    word.push(c);
                }
            }
            '"' => {
                in_word = true;
                while let Some(c) = chars.next() {
                    match c {
                        '"' => break,
                        '\\' => word.extend(chars.next()),
                        c => word.push(c),
                    }
                }
            }
            '\\' => {
                in_word = true;
                word.extend(chars.next());
            }
            ';' | '&' | '|' => {
                end_word(&mut word, &mut in_word, &mut words);
                if chars.peek() == Some(&c) {
                    chars.next();
                }
                if !words.is_empty() {
                    commands.push(std::mem::take(&mut words));
                }
            }
            c if c.is_whitespace() => end_word(&mut word, &mut in_word, &mut words),
            c => {
                in_word = true;
                word.push(c);
            }
        }
    }
    end_word(&mut word, &mut in_word, &mut words);
    if !words.is_empty() {
        commands.push(words);
    }
    commands
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    fn lines(text: &str) -> Vec<String> {
        text.lines().map(str::to_owned).collect()
    }

    #[test]
    fn compilations_follow_make_directories_and_cd() {
        let printed = lines(
            "make: Entering directory '/p'\n\
             cc -Iinclude -Wall -c -o src/main.o src/main.c\n\
             make -C lib\n\
             make[1]: Entering directory '/p/lib'\n\
             ccache g++-13 -std=c++17 -DNAME=\"a b\" \\\n\
             \t-c util.cpp -o util.o\n\
             ar rcs libutil.a util.o\n\
             make[1]: Leaving directory '/p/lib'\n\
             cd tools && CC=clang clang -c -o gen.o gen.c; cc -o app src/main.o\n\
             echo 'cc -c fake.c'\n\
             make: Leaving directory '/p'",
        );
        let entries = from_make_output(&printed, Path::new("/p"));
        let files: Vec<(&str, &str)> = entries.iter().map(|e| (e.directory.as_str(), e.file.as_str())).collect();
        let expected = [("/p", "/p/src/main.c"), ("/p/lib", "/p/lib/util.cpp"), ("/p/tools", "/p/tools/gen.c")];
        if cfg!(windows) {
            // Windows separates the joined parts with `\`: compare by component there, as text elsewhere.
            let paths = |files: &[(&str, &str)]| -> Vec<(PathBuf, PathBuf)> {
                files.iter().map(|(d, f)| (PathBuf::from(d), PathBuf::from(f))).collect()
            };
            assert_eq!(paths(&files), paths(&expected));
        } else {
            assert_eq!(files, expected);
        }
        assert_eq!(entries[0].arguments, ["cc", "-Iinclude", "-Wall", "-c", "-o", "src/main.o", "src/main.c"]);
        assert_eq!(entries[1].arguments, ["g++-13", "-std=c++17", "-DNAME=a b", "-c", "util.cpp", "-o", "util.o"]);
    }

    #[test]
    fn compilers_are_known_by_their_name() {
        for yes in ["cc", "/usr/bin/gcc", "x86_64-linux-gnu-g++", "clang++-18", "gcc-13.2", "c++"] {
            assert!(is_compiler(yes), "{yes}");
        }
        for no in ["ar", "ld", "echo", "clang-format", "gcc-ar", "make"] {
            assert!(!is_compiler(no), "{no}");
        }
    }

    #[test]
    fn a_makefile_project_gets_the_database_of_its_compilations() {
        let Some(_) = ide_core::process::find_executable("make", &ide_core::tool_path::search_path()) else {
            return;
        };
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(
            dir.join("Makefile"),
            "app: src/a.o src/b.o\n\t$(CC) -o $@ $^\nsrc/%.o: src/%.c\n\t$(CC) -Iinclude -c -o $@ $<\n",
        )
        .unwrap();
        std::fs::write(dir.join("src/a.c"), "int main(void) { return 0; }\n").unwrap();
        std::fs::write(dir.join("src/b.c"), "int b;\n").unwrap();
        let db = generate(dir, &BTreeMap::new(), &CancellationToken::new(), |_, _| {}).unwrap();
        assert_eq!(db.path, dir.join(FILE));
        assert_eq!(db.entries, 2);
        if db.recorder == CompileDatabaseRecorder::Make {
            assert!(!dir.join("app").exists(), "make -n builds nothing");
        }
        let json: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&db.path).unwrap()).unwrap();
        let file = json[0]["file"].as_str().unwrap();
        let ends = if cfg!(windows) { Path::new(file).ends_with("src/a.c") } else { file.ends_with("src/a.c") };
        assert!(ends, "{file}");
        assert!(json[0]["arguments"].as_array().unwrap().iter().any(|a| a == "-Iinclude"));
    }
}
