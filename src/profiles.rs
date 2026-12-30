//! Finds the user's `claude-<name>` PowerShell functions.
use anyhow::{Context, bail};
use std::path::{Path, PathBuf};

const VAR: &str = "CLAUDE_CONFIG_DIR";
/// Stands for each character of a string literal in the output of `mask`.
const STR: char = '\u{1}';

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Profile {
    /// For example `claude-work`.
    pub name: String,
    /// None: the default location, with CLAUDE_CONFIG_DIR unset.
    pub config_dir: Option<PathBuf>,
}

/// A function as found; `config_dir` is None when its folder cannot be worked out.
struct Found {
    name: String,
    config_dir: Option<Option<PathBuf>>,
}

/// When a name is defined twice the last definition counts, as in PowerShell.
#[cfg(test)]
pub fn parse(script: &str, home: &Path) -> Vec<Profile> {
    usable(scan(script, home))
}

pub fn discover() -> anyhow::Result<Vec<Profile>> {
    let home = std::env::var_os("USERPROFILE").context("USERPROFILE is not set")?;
    discover_in(Path::new(&home))
}

/// Uses the first folder whose profile files define any `claude-<name>` function.
fn discover_in(home: &Path) -> anyhow::Result<Vec<Profile>> {
    for shell in ["PowerShell", "WindowsPowerShell"] {
        for documents in ["Documents", r"OneDrive\Documents"] {
            let folder = home.join(documents).join(shell);
            let mut found: Vec<Found> = Vec::new();
            // PowerShell loads profile.ps1 first, so on a clash the other file wins.
            for file in ["Microsoft.PowerShell_profile.ps1", "profile.ps1"] {
                let path = folder.join(file);
                if !path.is_file() {
                    continue;
                }
                let bytes = std::fs::read(&path).with_context(|| format!("cannot read {}", path.display()))?;
                for new in scan(&decode(&bytes), home) {
                    if !found.iter().any(|f| f.name.eq_ignore_ascii_case(&new.name)) {
                        found.push(new);
                    }
                }
            }
            if found.is_empty() {
                continue;
            }
            let profiles = usable(found);
            if profiles.is_empty() {
                bail!("the claude-<name> functions in {} set {VAR} in a way clgrid cannot read", folder.display());
            }
            return Ok(profiles);
        }
    }
    bail!(
        "no claude-<name> functions found in the PowerShell or WindowsPowerShell profiles under {} (Documents or OneDrive\\Documents)",
        home.display()
    )
}

fn usable(found: Vec<Found>) -> Vec<Profile> {
    found.into_iter().filter_map(|f| Some(Profile { name: f.name, config_dir: f.config_dir? })).collect()
}

/// Windows PowerShell 5 often saves scripts as UTF-16.
fn decode(bytes: &[u8]) -> String {
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        let units: Vec<u16> = rest.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect();
        return String::from_utf16_lossy(&units);
    }
    String::from_utf8_lossy(bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes)).into_owned()
}

fn scan(script: &str, home: &Path) -> Vec<Found> {
    let text: Vec<char> = script.chars().collect();
    let code = mask(&text);
    let mut found: Vec<Found> = Vec::new();
    let mut i = 0;
    while i < code.len() {
        if !function_at(&code, i) {
            i += 1;
            continue;
        }
        let start = skip_space(&code, i + "function".len());
        let mut end = start;
        while end < code.len() && !code[end].is_whitespace() && !"{}();".contains(code[end]) {
            end += 1;
        }
        i = end;
        let mut open = skip_space(&code, end);
        if code.get(open) == Some(&'(') {
            match matching(&code, open, '(', ')') {
                Some(close) => open = skip_space(&code, close + 1),
                None => continue,
            }
        }
        if code.get(open) != Some(&'{') {
            continue;
        }
        let Some(close) = matching(&code, open, '{', '}') else { continue };
        // Going past the body also skips nested functions, which are not callable from outside.
        i = close + 1;

        let full: String = code[start..end].iter().collect();
        let name = match full.split_once(':') {
            Some((scope, name)) if ["global", "script"].contains(&scope.to_ascii_lowercase().as_str()) => name,
            _ => &full,
        };
        if name.len() <= "claude-".len() || !starts_with(&code, start + full.len() - name.len(), "claude-") {
            continue;
        }
        let config_dir = config_dir(&text[open + 1..close], &code[open + 1..close], home);
        match found.iter_mut().find(|f| f.name.eq_ignore_ascii_case(name)) {
            Some(earlier) => earlier.config_dir = config_dir,
            None => found.push(Found { name: name.to_string(), config_dir }),
        }
    }
    found
}

/// The script with comments as spaces and string literals as `STR`, position for position.
fn mask(text: &[char]) -> Vec<char> {
    let mut code = text.to_vec();
    let mut i = 0;
    while i < text.len() {
        let token_start = i == 0 || text[i - 1].is_whitespace() || ";(){}|&,=".contains(text[i - 1]);
        let (end, fill) = if starts_with(text, i, "<#") {
            (find(text, i + 2, "#>"), ' ')
        } else if text[i] == '#' && token_start {
            let len = text[i..].iter().position(|c| "\r\n".contains(*c));
            (len.map_or(text.len(), |n| i + n), ' ')
        } else if text[i] == '`' {
            let continuation = text.get(i + 1).is_some_and(|c| c.is_whitespace());
            (i + 2, if continuation { ' ' } else { STR })
        } else if let Some(end) = string_end(text, i) {
            (end, STR)
        } else {
            i += 1;
            continue;
        };
        let end = end.min(text.len());
        code[i..end].fill(fill);
        i = end;
    }
    code
}

/// The position after the string literal starting at `i`, or None if there is none.
fn string_end(text: &[char], i: usize) -> Option<usize> {
    if text[i] == '@' {
        let quote = *text.get(i + 1).filter(|c| "'\"".contains(**c))?;
        let mut line_end = i + 2;
        while text.get(line_end).is_some_and(|c| " \t\r".contains(*c)) {
            line_end += 1;
        }
        return (text.get(line_end) == Some(&'\n')).then(|| find(text, line_end, &format!("\n{quote}@")));
    }
    let quote = text[i];
    if !"'\"".contains(quote) {
        return None;
    }
    let mut j = i + 1;
    while j < text.len() {
        if text[j] == quote {
            if text.get(j + 1) != Some(&quote) {
                return Some(j + 1);
            }
            j += 2;
        } else if quote == '"' && text[j] == '`' {
            j += 2;
        } else if quote == '"' && starts_with(text, j, "$(") {
            j = subexpression_end(text, j + 1);
        } else {
            j += 1;
        }
    }
    Some(text.len())
}

/// `"$( ... )"` may hold quotes of its own. `i` is at the opening parenthesis.
fn subexpression_end(text: &[char], mut i: usize) -> usize {
    let mut depth = 0;
    while i < text.len() {
        if let Some(end) = string_end(text, i) {
            i = end;
            continue;
        }
        match text[i] {
            '(' => depth += 1,
            ')' => depth -= 1,
            _ => {}
        }
        i += 1;
        if depth == 0 {
            break;
        }
    }
    i
}

/// The position after the next `needle`, or the end of the text.
fn find(text: &[char], from: usize, needle: &str) -> usize {
    (from..text.len()).find(|&i| starts_with(text, i, needle)).map_or(text.len(), |i| i + needle.len())
}

/// Ignores ASCII case; `prefix` is ASCII.
fn starts_with(text: &[char], at: usize, prefix: &str) -> bool {
    text.len() >= at + prefix.len() && text[at..].iter().zip(prefix.chars()).all(|(a, b)| a.eq_ignore_ascii_case(&b))
}

fn skip_space(code: &[char], mut i: usize) -> usize {
    while code.get(i).is_some_and(|c| c.is_whitespace()) {
        i += 1;
    }
    i
}

/// Is the `function` keyword here, at the start of a statement?
fn function_at(code: &[char], i: usize) -> bool {
    let word = "function";
    starts_with(code, i, word)
        && code.get(i + word.len()).is_some_and(|c| c.is_whitespace())
        && code[..i].iter().rev().find(|c| !" \t".contains(**c)).is_none_or(|c| "\r\n;{}()&|".contains(*c))
}

fn matching(code: &[char], open: usize, left: char, right: char) -> Option<usize> {
    let mut depth = 0;
    for (i, &c) in code.iter().enumerate().skip(open) {
        if c == left {
            depth += 1;
        } else if c == right {
            depth -= 1;
            if depth == 0 {
                return Some(i);
            }
        }
    }
    None
}

fn is_name_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Reads one function body. None: it sets the folder in a way we cannot work out.
fn config_dir(text: &[char], code: &[char], home: &Path) -> Option<Option<PathBuf>> {
    let lower = text.iter().collect::<String>().to_ascii_lowercase();
    let lower_code = code.iter().collect::<String>().to_ascii_lowercase();
    let set_by_command = ["set-item", "new-item", "set-content", "setenvironmentvariable"]
        .iter()
        .any(|command| lower_code.contains(command));
    if set_by_command && lower.contains(&VAR.to_ascii_lowercase()) {
        return None;
    }

    let mut saved = vec!["prev".to_string()];
    let mut dir: Option<PathBuf> = None;
    for i in 0..code.len() {
        let Some(after) = [format!("$env:{VAR}"), format!("${{env:{VAR}}}")]
            .iter()
            .find(|v| starts_with(code, i, v))
            .map(|v| i + v.len())
        else {
            continue;
        };
        if code.get(after).is_some_and(|c| is_name_char(*c)) {
            continue;
        }
        let op = skip_space(code, after);
        if starts_with(code, op, "+=") || starts_with(code, op, "??=") {
            return None;
        }
        if code.get(op) != Some(&'=') {
            saved.extend(assigned_variable(&code[..i]));
            continue;
        }
        let start = skip_space(code, op + 1);
        // `${HOME}` holds a brace that does not end the statement.
        let from = if starts_with(code, start, "${") { find(code, start, "}") } else { start };
        let len = code[from..].iter().position(|c| "\r\n;}".contains(*c));
        let end = len.map_or(code.len(), |n| from + n);
        // Take strings from the text, but leave comments blank.
        let value: String = (start..end).map(|j| if code[j] == STR { text[j] } else { code[j] }).collect();
        let value = value.trim();
        if let Some(name) = value.strip_prefix('$')
            && saved.iter().any(|s| s.eq_ignore_ascii_case(name))
        {
            continue;
        }
        if value.eq_ignore_ascii_case("$null") || value == "\"\"" || value == "''" {
            continue;
        }
        let new = expand(value, home)?;
        if dir.as_ref().is_some_and(|d| *d != new) {
            return None;
        }
        dir = Some(new);
    }
    Some(dir)
}

/// The variable `x` when the code ends in `$x = `.
fn assigned_variable(code: &[char]) -> Option<String> {
    let before: String = code.iter().collect();
    let target = before.trim_end().strip_suffix('=')?.trim_end();
    let (_, name) = target.rsplit_once('$')?;
    (!name.is_empty() && name.chars().all(is_name_char)).then(|| name.to_string())
}

/// Evaluates a quoted path or a lone home variable; None for anything else.
fn expand(value: &str, home: &Path) -> Option<PathBuf> {
    const HOME_VARS: [&str; 4] = ["${HOME}", "$HOME", "${env:USERPROFILE}", "$env:USERPROFILE"];
    let quote = value.chars().next().filter(|c| "'\"".contains(*c));
    let Some(quote) = quote else {
        return HOME_VARS.iter().any(|v| v.eq_ignore_ascii_case(value)).then(|| home.to_path_buf());
    };
    let chars: Vec<char> = value.chars().collect();
    if string_end(&chars, 0) != Some(chars.len()) || chars.len() < 2 || chars.last() != Some(&quote) {
        return None;
    }
    let inner: String = chars[1..chars.len() - 1].iter().collect();
    let inner = inner.replace(&format!("{quote}{quote}"), &quote.to_string());

    let mut rest = None;
    if let Some(tail) = inner.strip_prefix('~')
        && (tail.is_empty() || tail.starts_with(['\\', '/']))
    {
        rest = Some(tail);
    } else if quote == '"' {
        rest = HOME_VARS.iter().find_map(|v| {
            let tail = inner.get(v.len()..)?;
            let whole = v.ends_with('}') || !tail.starts_with(|c| is_name_char(c) || c == ':');
            (inner[..v.len()].eq_ignore_ascii_case(v) && whole).then_some(tail)
        });
    }
    let literal = rest.unwrap_or(&inner);
    // Another variable, or an escape, that we do not evaluate.
    if literal.contains(['$', '`']) {
        return None;
    }
    let path = match rest {
        Some(tail) => {
            let mut path = home.as_os_str().to_owned();
            path.push(tail);
            PathBuf::from(path)
        }
        None => PathBuf::from(literal),
    };
    (rest.is_some() || path.is_absolute()).then_some(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    const HOME: &str = r"C:\Users\me";

    const REAL: &str = r#"
function claude-work {
    # comment
    $prev = $env:CLAUDE_CONFIG_DIR
    Remove-Item Env:CLAUDE_CONFIG_DIR -ErrorAction SilentlyContinue
    try { claude @args } finally { $env:CLAUDE_CONFIG_DIR = $prev }
}
function claude-personal {
    $prev = $env:CLAUDE_CONFIG_DIR
    $env:CLAUDE_CONFIG_DIR = "$HOME\.claude-personal"
    try { claude @args } finally { $env:CLAUDE_CONFIG_DIR = $prev }
}
"#;

    /// Names with folders relative to HOME, or "-" for none.
    fn parsed(script: &str) -> Vec<(String, String)> {
        parse(script, Path::new(HOME))
            .into_iter()
            .map(|p| (p.name, p.config_dir.map_or("-".into(), |d| d.display().to_string())))
            .collect()
    }

    fn names(script: &str) -> Vec<String> {
        parsed(script).into_iter().map(|p| p.0).collect()
    }

    /// The folder of a function that assigns `value`; None when the profile is skipped.
    fn dir_of(value: &str) -> Option<String> {
        let script = format!("function claude-x {{ $env:CLAUDE_CONFIG_DIR = {value}; claude @args }}");
        parsed(&script).pop().map(|p| p.1)
    }

    #[test]
    fn real_shape() {
        let expected = [
            Profile { name: "claude-work".into(), config_dir: None },
            Profile { name: "claude-personal".into(), config_dir: Some(Path::new(HOME).join(".claude-personal")) },
        ];
        assert_eq!(parse(REAL, Path::new(HOME)), expected);
        assert_eq!(parse(&REAL.replace('\n', "\r\n"), Path::new(HOME)), expected);
    }

    #[test]
    fn functions_on_one_line() {
        let script = r#"function claude-a { claude };function claude-b{ $env:CLAUDE_CONFIG_DIR = "~\b"; claude }; function claude-c { claude }"#;
        assert_eq!(names(script), ["claude-a", "claude-b", "claude-c"]);
        assert_eq!(parsed(script)[1].1, r"C:\Users\me\b");
    }

    #[test]
    fn braces_in_comments_and_strings_do_not_count() {
        let script = r##"
function claude-a {
    # } it's
    <# } " #>
    Write-Host "} `" }" '}' "a $("}" + ')') }" foo#bar `}
    $x = @"
} " function claude-no { }
"@
    $y = @'
}
'@
    $env:CLAUDE_CONFIG_DIR = "$HOME\a" # "$HOME\wrong"
}
function claude-b { claude }
"##;
        assert_eq!(parsed(script), [("claude-a".into(), r"C:\Users\me\a".into()), ("claude-b".into(), "-".into())]);
    }

    #[test]
    fn text_that_is_not_a_definition_is_ignored() {
        let script = r#"
# function claude-comment { }
<# function claude-block { } #>
$s = "function claude-string { }"
Write-Host function claude-arg { }
function other { function claude-nested { } }
function claude- { }
function claudex { }
myfunction claude-suffix { }
function claude-real { claude }
function claude-open { claude
"#;
        assert_eq!(names(script), ["claude-real"]);
    }

    #[test]
    fn definition_variants() {
        let script =
            "FUNCTION global:Claude-One ($a, $b) { claude }\nif ($true) {\n  function claude-two\n  {\n claude }\n}";
        assert_eq!(names(script), ["Claude-One", "claude-two"]);
    }

    #[test]
    fn expands_home_forms() {
        for value in [
            r#""$HOME\.c""#,
            r#""${HOME}\.c""#,
            r#""$env:USERPROFILE\.c""#,
            r#""${env:USERPROFILE}\.c""#,
            r#""~\.c""#,
            r"'~\.c'",
            r#""$home\.c""#,
            r"'C:\Users\me\.c'",
        ] {
            assert_eq!(dir_of(value).as_deref(), Some(r"C:\Users\me\.c"), "{value}");
        }
        for value in ["$HOME", "${HOME}", "$env:USERPROFILE", r#""$HOME""#] {
            assert_eq!(dir_of(value).as_deref(), Some(HOME), "{value}");
        }
        assert_eq!(dir_of(r#""D:\my claude""#).as_deref(), Some(r"D:\my claude"));
    }

    #[test]
    fn skips_what_it_cannot_resolve() {
        for value in [
            r#""$base\.c""#,
            r#""$HOME\$name""#,
            r#""$HOMEDIR\.c""#,
            r#""$env:APPDATA\c""#,
            r#""$(Get-Dir)\c""#,
            r"'$HOME\.c'",
            "$other",
            r#"$HOME + "\.c""#,
            r#"Join-Path $HOME ".c""#,
            r#""relative""#,
        ] {
            assert_eq!(dir_of(value), None, "{value}");
        }
        for body in [
            r#"Set-Item Env:CLAUDE_CONFIG_DIR "D:\c""#,
            r#"$env:CLAUDE_CONFIG_DIR += "x""#,
            r#"if ($a) { $env:CLAUDE_CONFIG_DIR = "D:\a" } else { $env:CLAUDE_CONFIG_DIR = "D:\b" }"#,
        ] {
            assert!(names(&format!("function claude-x {{ {body} }}")).is_empty(), "{body}");
        }
    }

    #[test]
    fn restoring_or_clearing_is_not_a_folder() {
        assert_eq!(dir_of("$null").as_deref(), Some("-"));
        assert_eq!(dir_of("''").as_deref(), Some("-"));
        assert_eq!(dir_of("$prev").as_deref(), Some("-"));
        let script = r#"function claude-x { $old = $env:CLAUDE_CONFIG_DIR; ${env:CLAUDE_CONFIG_DIR} = "D:\c"; claude; $env:CLAUDE_CONFIG_DIR = $old }"#;
        assert_eq!(parsed(script)[0].1, r"D:\c");
    }

    #[test]
    fn duplicates_keep_place_and_last_definition() {
        let script = r#"
function claude-a { $env:CLAUDE_CONFIG_DIR = "D:\1" }
function claude-b { }
function Claude-A { $env:CLAUDE_CONFIG_DIR = "D:\2" }
function claude-c { }
function claude-c { $env:CLAUDE_CONFIG_DIR = $unknown }
"#;
        assert_eq!(parsed(script), [("claude-a".into(), r"D:\2".into()), ("claude-b".into(), "-".into())]);
    }

    #[test]
    fn odd_input_does_not_panic() {
        for script in ["", "`", "@'", "\"", "\"$(", "<#", "function", "function ", "function claude-é", "'\u{1}"] {
            assert!(names(script).is_empty(), "{script}");
        }
        // Every truncation of a real script must also be safe.
        for (i, _) in REAL.char_indices() {
            names(&REAL[..i]);
        }
    }

    fn write(home: &Path, file: &str, bytes: impl AsRef<[u8]>) {
        let path = home.join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }

    fn discovered(home: &Path) -> Vec<String> {
        discover_in(home).unwrap().into_iter().map(|p| p.name).collect()
    }

    #[test]
    fn discover_merges_files_and_prefers_the_first_folder() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        write(home, r"Documents\WindowsPowerShell\profile.ps1", "function claude-old { }");
        assert_eq!(discovered(home), ["claude-old"]);
        write(home, r"OneDrive\Documents\PowerShell\profile.ps1", "function claude-cloud { }");
        assert_eq!(discovered(home), ["claude-cloud"]);
        // A folder without profile files does not hide the next one.
        fs::create_dir_all(home.join(r"Documents\PowerShell\Modules")).unwrap();
        assert_eq!(discovered(home), ["claude-cloud"]);
        write(
            home,
            r"Documents\PowerShell\profile.ps1",
            "function claude-b { }\nfunction claude-a { $env:CLAUDE_CONFIG_DIR = 'D:\\wrong' }",
        );
        write(
            home,
            r"Documents\PowerShell\Microsoft.PowerShell_profile.ps1",
            "\u{feff}function claude-a { $env:CLAUDE_CONFIG_DIR = \"$HOME\\.a\" }",
        );
        let profiles = discover_in(home).unwrap();
        assert_eq!(profiles.len(), 2);
        assert_eq!(profiles[0].config_dir, Some(home.join(".a")));
        assert_eq!(profiles[1].name, "claude-b");
    }

    #[test]
    fn discover_reads_utf16() {
        let home = tempfile::tempdir().unwrap();
        let text = "\u{feff}function claude-a { }";
        let bytes: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
        write(home.path(), r"OneDrive\Documents\WindowsPowerShell\profile.ps1", bytes);
        assert_eq!(discovered(home.path()), ["claude-a"]);
    }

    #[test]
    fn discover_errors_are_clear() {
        let home = tempfile::tempdir().unwrap();
        let error = discover_in(home.path()).unwrap_err().to_string();
        assert!(error.contains("no claude-<name> functions found"), "{error}");
        write(home.path(), r"Documents\PowerShell\profile.ps1", "function claude-a { $env:CLAUDE_CONFIG_DIR = $x }");
        let error = discover_in(home.path()).unwrap_err().to_string();
        assert!(error.contains("cannot read"), "{error}");
    }
}
