// Copyright (c) Danil Klimov (lyoraeth)
// SPDX-License-Identifier: GPL-3.0-or-later

//! Manages registration and deregistration of hooks in AI agent configuration files.

use std::{
    fs,
    path::{Path, PathBuf},
};

use serde_json::{Value, json};

const CLAUDE_EVENTS: [&str; 6] = ["UserPromptSubmit", "PreToolUse", "PostToolUse", "Notification", "Stop", "SessionEnd"];
const CURSOR_EVENTS: [&str; 5] = ["beforeSubmitPrompt", "afterFileEdit", "afterShellExecution", "stop", "sessionEnd"];
const KIMI_EVENTS: [&str; 9] =
    ["TurnStarted", "UserPromptSubmit", "PreToolUse", "PostToolUse", "PermissionRequest", "Stop", "StopFailure", "Interrupt", "SessionEnd"];

fn home() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE").map(PathBuf::from)
}

/// Returns the current executable's absolute path and its lowercase file name.
/// The file name identifies this module's hooks.
fn exe() -> Option<(String, String)> {
    let path = std::env::current_exe().ok()?;
    let name = path.file_name()?.to_str()?.to_lowercase();
    Some((path.to_str()?.to_owned(), name))
}

/// These agents take shell commands. Double quotes protect spaces but still allow expansion.
fn shell_exe(exe: &str) -> Option<String> {
    let exe = exe.replace('\\', "/");
    let (drive, path) = exe.split_once(":/")?;
    if drive.len() != 1 || !drive.as_bytes()[0].is_ascii_alphabetic() || !path.chars().all(|c| c.is_alphanumeric() || matches!(c, '/' | ' ' | '.' | '-' | '_'))
    {
        return None;
    }
    Some(if exe.contains(' ') { format!("\"{exe}\"") } else { exe })
}

/// Checks if a hook command belongs to this module.
fn is_ours(cmd: &str, exe_name: &str, agent: &str) -> bool {
    let Some(path) = cmd.strip_suffix(&format!(" {agent}")) else { return false };
    let path = Path::new(path.trim_matches('"'));
    path.is_absolute() && path.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.to_lowercase() == exe_name)
}

/// Synchronizes hooks for all detected agents (adds or removes them). Errors go to the log.
pub fn sync(add: bool) {
    let (Some(home), Some((exe, name))) = (home(), exe()) else { return };
    if !sync_shell_hooks(&home, &exe, &name, add) {
        proto::warn!("agents", "shell hooks skipped: unsupported executable path: {exe}");
        let _ = proto::send(&crate::events::unsupported_path(proto::language()));
    }
    let codex = std::env::var_os("CODEX_HOME").filter(|p| !p.is_empty()).map(PathBuf::from).unwrap_or_else(|| home.join(".codex"));
    if codex.is_dir() {
        let path = codex.join("config.toml");
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => return proto::warn!("agents", "hooks: {}: {e}", path.display()),
        };
        if let Some(new) = merge_codex(&text, &exe, &name, add) {
            write(&path, &new);
        }
    }
}

fn sync_shell_hooks(home: &Path, exe: &str, name: &str, add: bool) -> bool {
    let claude = home.join(".claude");
    let cursor = home.join(".cursor");
    let kimi = home.join(".kimi-code");
    if !claude.is_dir() && !cursor.is_dir() && !kimi.is_dir() {
        return true;
    }
    // On upgrade, remove any old unsafe commands even if registration is now blocked.
    let path = shell_exe(exe);
    let register = add && path.is_some();
    let command = |agent: &str| path.as_ref().map(|p| format!("{p} {agent}")).unwrap_or_default();
    if claude.is_dir() {
        update_json(&claude.join("settings.json"), |v| merge_claude(v, &command("claude"), name, register));
    }
    if cursor.is_dir() {
        update_json(&cursor.join("hooks.json"), |v| merge_cursor(v, &command("cursor"), name, register));
    }
    if kimi.is_dir() {
        let config = kimi.join("config.toml");
        let text = match fs::read_to_string(&config) {
            Ok(text) => Some(text),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(String::new()),
            Err(e) => {
                proto::warn!("agents", "hooks: {}: {e}", config.display());
                None
            }
        };
        if let Some(text) = text
            && let Some(new) = merge_kimi(&text, &command("kimi"), name, register)
        {
            write(&config, &new);
        }
    }
    !add || register
}

fn write(path: &PathBuf, text: &str) {
    match fs::write(path, text) {
        Ok(()) => proto::info!("agents", "hooks updated: {}", path.display()),
        Err(e) => proto::error!("agents", "hooks: {}: {e}", path.display()),
    }
}

/// Reads a JSON file (a missing file is an empty object), applies a mutation, and writes it
/// back only if changed. A file that fails to parse is left untouched: it is someone else's config.
fn update_json(path: &PathBuf, merge: impl FnOnce(&mut Value) -> bool) {
    let mut v = match fs::read_to_string(path) {
        Ok(t) => match serde_json::from_str::<Value>(&t) {
            Ok(v) if v.is_object() => v,
            _ => return proto::warn!("agents", "hooks: {} not parsed, skipped", path.display()),
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => json!({}),
        Err(e) => return proto::warn!("agents", "hooks: {}: {e}", path.display()),
    };
    if merge(&mut v)
        && let Ok(text) = serde_json::to_string_pretty(&v)
    {
        write(path, &(text + "\n"));
    }
}

/// Removes outdated hooks of this module from a list, keeping at most one matching `cmd`.
/// Claude nests hooks inside groups (`nested`). Returns whether a current hook was found
/// and whether the list changed.
fn prune(list: &mut Vec<Value>, cmd: &str, exe_name: &str, agent: &str, nested: bool) -> (bool, bool) {
    let mut found = false;
    let mut changed = false;
    let mut keep = |h: &Value| {
        let c = h["command"].as_str().unwrap_or("");
        if !is_ours(c, exe_name, agent) {
            return true;
        }
        if c == cmd && !found {
            found = true;
            return true;
        }
        changed = true;
        false
    };
    if nested {
        for group in list.iter_mut() {
            if let Some(hooks) = group["hooks"].as_array_mut() {
                hooks.retain(&mut keep);
            }
        }
        let before = list.len();
        list.retain(|g| g["hooks"].as_array().is_none_or(|h| !h.is_empty()));
        changed |= list.len() != before;
    } else {
        list.retain(keep);
    }
    (found, changed)
}

/// Merges agent hook events to the desired state, adding or removing module-specific hooks.
/// Events left empty after removal are deleted entirely.
#[allow(clippy::too_many_arguments)]
fn merge_events(
    hooks: &mut serde_json::Map<String, Value>,
    events: &[&str],
    cmd: &str,
    exe_name: &str,
    agent: &str,
    add: bool,
    nested: bool,
    hook: impl Fn(&str) -> Value,
) -> bool {
    let mut changed = false;
    for ev in events {
        if !add && !hooks.contains_key(*ev) {
            continue;
        }
        let list = hooks.entry(*ev).or_insert_with(|| json!([]));
        let Some(list) = list.as_array_mut() else { continue };
        let target = if add { cmd } else { "" };
        let (found, pruned) = prune(list, target, exe_name, agent, nested);
        changed |= pruned;
        if add && !found {
            list.push(hook(ev));
            changed = true;
        }
        if !add && pruned && list.is_empty() {
            hooks.remove(*ev);
        }
    }
    changed
}

fn merge_claude(v: &mut Value, cmd: &str, exe_name: &str, add: bool) -> bool {
    let obj = v.as_object_mut().unwrap();
    if !add && !obj.contains_key("hooks") {
        return false;
    }
    let Some(hooks) = obj.entry("hooks").or_insert_with(|| json!({})).as_object_mut() else { return false };
    merge_events(hooks, &CLAUDE_EVENTS, cmd, exe_name, "claude", add, true, |ev| {
        let hook = json!({ "type": "command", "command": cmd, "async": true, "timeout": 5 });
        // Matcher required for tool events to trigger universally
        if ev.ends_with("ToolUse") { json!({ "matcher": "*", "hooks": [hook] }) } else { json!({ "hooks": [hook] }) }
    })
}

fn merge_cursor(v: &mut Value, cmd: &str, exe_name: &str, add: bool) -> bool {
    let obj = v.as_object_mut().unwrap();
    if !add && !obj.contains_key("hooks") {
        return false;
    }
    let mut changed = false;
    if add && !obj.contains_key("version") {
        obj.insert("version".into(), json!(1));
        changed = true;
    }
    let Some(hooks) = obj.entry("hooks").or_insert_with(|| json!({})).as_object_mut() else { return changed };
    changed | merge_events(hooks, &CURSOR_EVENTS, cmd, exe_name, "cursor", add, false, |_| json!({ "command": cmd, "timeout": 5 }))
}

/// Updates Codex config.toml. Preserves foreign `notify` entries as Codex only supports one.
fn merge_codex(text: &str, exe: &str, exe_name: &str, add: bool) -> Option<String> {
    let value = toml::Value::String(exe.to_owned());
    let line = format!("notify = [{value}, 'codex']");
    let mut lines: Vec<&str> = text.lines().collect();
    let top = lines.iter().position(|l| l.trim_start().starts_with('[')).unwrap_or(lines.len());
    let ours = |l: &str| {
        let l = l.to_lowercase();
        l.contains(exe_name) && l.contains("codex")
    };
    match lines[..top].iter().position(|l| l.trim_start().starts_with("notify") && l.contains('=')) {
        Some(i) if add && lines[i] == line => None,
        Some(i) if ours(lines[i]) => {
            if add {
                lines[i] = &line;
            } else {
                lines.remove(i);
            }
            Some(lines.join("\n") + "\n")
        }
        Some(_) => {
            if add {
                proto::warn!("agents", "hooks: Codex config.toml already has notify, skipped");
            }
            None
        }
        None if add => {
            lines.insert(0, &line);
            Some(lines.join("\n") + "\n")
        }
        None => None,
    }
}

/// Updates Kimi Code's `[[hooks]]` array without touching foreign hooks or other config values.
fn merge_kimi(text: &str, cmd: &str, exe_name: &str, add: bool) -> Option<String> {
    let mut table = toml::from_str::<toml::value::Table>(text).map_err(|e| proto::warn!("agents", "hooks: Kimi config.toml not parsed, skipped: {e}")).ok()?;
    if !add && !table.contains_key("hooks") {
        return None;
    }
    let Some(list) = table.entry("hooks").or_insert_with(|| toml::Value::Array(Vec::new())).as_array_mut() else {
        proto::warn!("agents", "hooks: Kimi config.toml has a non-array hooks value, skipped");
        return None;
    };
    let mut found = [false; KIMI_EVENTS.len()];
    let mut changed = false;
    list.retain(|hook| {
        let command = hook.get("command").and_then(toml::Value::as_str).unwrap_or("");
        if !is_ours(command, exe_name, "kimi") {
            return true;
        }
        let event = hook.get("event").and_then(toml::Value::as_str).unwrap_or("");
        if add
            && command == cmd
            && let Some(i) = KIMI_EVENTS.iter().position(|e| *e == event)
            && !found[i]
        {
            found[i] = true;
            return true;
        }
        changed = true;
        false
    });
    if add {
        for (i, event) in KIMI_EVENTS.iter().enumerate() {
            if found[i] {
                continue;
            }
            let mut hook = toml::value::Table::new();
            hook.insert("event".into(), toml::Value::String((*event).into()));
            hook.insert("command".into(), toml::Value::String(cmd.to_owned()));
            hook.insert("timeout".into(), toml::Value::Integer(5));
            list.push(toml::Value::Table(hook));
            changed = true;
        }
    } else if changed && list.is_empty() {
        table.remove("hooks");
    }
    if !changed {
        return None;
    }
    toml::to_string_pretty(&table).map_err(|e| proto::warn!("agents", "hooks: Kimi config.toml not serialized, skipped: {e}")).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXE: &str = "polynya-agents.exe";
    const CMD: &str = "C:/m/polynya-agents.exe claude";

    #[test]
    fn shell_paths() {
        assert_eq!(shell_exe(r"C:\m\polynya-agents.exe").unwrap(), "C:/m/polynya-agents.exe");
        assert_eq!(shell_exe(r"D:\Мои 项目\ソフト_1.2\polynya-agents.exe").unwrap(), r#""D:/Мои 项目/ソフト_1.2/polynya-agents.exe""#);
        for ch in "&;|$%!^'\"()[]{}#~<>*?\t\n".chars().chain(['\u{60}', '“', '”']) {
            for prefix in ["Tools", "My Tools"] {
                assert!(shell_exe(&format!(r"C:\{prefix}{ch}\{EXE}")).is_none());
            }
        }
        assert!(shell_exe(r"\\server\share\polynya-agents.exe").is_none());
        assert!(shell_exe("polynya-agents.exe").is_none());
    }

    #[test]
    fn blocked_registration_removes_legacy_hooks_only() {
        let home = std::env::temp_dir().join(format!("polynya-hooks-{}", std::process::id()));
        fs::create_dir(&home).unwrap();
        let configs = [".claude/settings.json", ".cursor/hooks.json", ".kimi-code/config.toml"];
        for config in configs {
            fs::create_dir(home.join(config).parent().unwrap()).unwrap();
        }
        let safe = r"C:\Мои программы\polynya-agents.exe";
        assert!(sync_shell_hooks(&home, safe, EXE, true));
        for config in configs {
            let path = home.join(config);
            let contents = fs::read_to_string(&path).unwrap();
            assert!(contents.contains("C:/Мои программы/polynya-agents.exe"));
            fs::write(path, contents.replace("Мои программы", "Dev&Work")).unwrap();
        }
        let cursor = home.join(configs[1]);
        let mut v: Value = serde_json::from_str(&fs::read_to_string(&cursor).unwrap()).unwrap();
        let foreign = json!({"command": "C:/m/other-polynya-agents.exe cursor"});
        v["hooks"]["stop"].as_array_mut().unwrap().push(foreign.clone());
        fs::write(&cursor, v.to_string()).unwrap();
        let blocked = r"C:\Dev&Work\polynya-agents.exe";
        assert!(!sync_shell_hooks(&home, blocked, EXE, true));
        assert!(sync_shell_hooks(&home, blocked, EXE, false));
        let v: Value = serde_json::from_str(&fs::read_to_string(&cursor).unwrap()).unwrap();
        assert_eq!(v["hooks"]["stop"], json!([foreign]));
        for config in configs {
            let path = home.join(config);
            assert!(!fs::read_to_string(&path).unwrap().contains("Dev&Work"));
            fs::remove_file(&path).unwrap();
            fs::remove_dir(path.parent().unwrap()).unwrap();
        }
        fs::remove_dir(home).unwrap();
    }

    #[test]
    fn claude_merge_is_idempotent_and_keeps_foreign() {
        let mut v = json!({ "model": "opus", "hooks": { "Stop": [{ "hooks": [{ "type": "command", "command": "notify.ps1" }] }] } });
        assert!(merge_claude(&mut v, CMD, EXE, true));
        assert!(!merge_claude(&mut v, CMD, EXE, true));
        let stop = v["hooks"]["Stop"].as_array().unwrap();
        assert_eq!(stop.len(), 2);
        assert_eq!(stop[0]["hooks"][0]["command"], "notify.ps1");
        assert_eq!(v["hooks"]["PreToolUse"][0]["matcher"], "*");
        assert_eq!(v.as_object().unwrap().keys().next().unwrap(), "model");
    }

    #[test]
    fn claude_unregister_keeps_foreign_and_drops_empty() {
        let mut v = json!({ "hooks": { "Stop": [{ "hooks": [{ "command": "notify.ps1" }] }] } });
        merge_claude(&mut v, CMD, EXE, true);
        assert!(merge_claude(&mut v, CMD, EXE, false));
        assert_eq!(v["hooks"]["Stop"].as_array().unwrap().len(), 1);
        assert!(v["hooks"].get("PreToolUse").is_none());
        assert!(!merge_claude(&mut v, CMD, EXE, false));
    }

    #[test]
    fn cursor_merge() {
        let cmd = "C:/m/polynya-agents.exe cursor";
        let mut v = json!({});
        assert!(merge_cursor(&mut v, cmd, EXE, true));
        assert_eq!(v["version"], 1);
        assert_eq!(v["hooks"]["stop"][0]["command"], cmd);
        assert!(!merge_cursor(&mut v, cmd, EXE, true));
        assert!(merge_cursor(&mut v, cmd, EXE, false));
        assert!(v["hooks"].as_object().unwrap().is_empty());
    }

    #[test]
    fn kimi_merge_is_idempotent_and_preserves_foreign_hooks() {
        let cmd = "C:/m/polynya-agents.exe kimi";
        let input = "model = \"k2\"\n\n[[hooks]]\nevent = \"Stop\"\ncommand = \"other-hook\"\ntimeout = 10\n";
        let new = merge_kimi(input, cmd, EXE, true).unwrap();
        assert!(merge_kimi(&new, cmd, EXE, true).is_none());
        let parsed = toml::from_str::<toml::Value>(&new).unwrap();
        let hooks = parsed["hooks"].as_array().unwrap();
        assert_eq!(hooks.len(), KIMI_EVENTS.len() + 1);
        assert!(hooks.iter().any(|h| h["command"].as_str() == Some("other-hook")));
        assert!(hooks.iter().any(|h| h["event"].as_str() == Some("PermissionRequest")));

        let removed = merge_kimi(&new, cmd, EXE, false).unwrap();
        assert!(merge_kimi(&removed, cmd, EXE, false).is_none());
        let parsed = toml::from_str::<toml::Value>(&removed).unwrap();
        assert_eq!(parsed["hooks"].as_array().unwrap().len(), 1);
        assert_eq!(parsed["model"].as_str(), Some("k2"));

        let ours = merge_kimi("", cmd, EXE, true).unwrap();
        let removed = merge_kimi(&ours, cmd, EXE, false).unwrap();
        assert!(!removed.contains("[[hooks]]"));
        assert!(merge_kimi("not = [", cmd, EXE, true).is_none());
    }

    #[test]
    fn codex_notify() {
        let exe = r"C:\m\polynya-agents.exe";
        let new = merge_codex("model = \"o3\"\n\n[tui]\nx = 1\n", exe, EXE, true).unwrap();
        assert_eq!(toml::from_str::<toml::Table>(&new).unwrap()["notify"][0].as_str(), Some(exe));
        let special = r"C:\Danil's Tools & Apps\polynya-agents.exe";
        let config = merge_codex("", special, EXE, true).unwrap();
        let parsed = toml::from_str::<toml::Table>(&config).unwrap();
        assert_eq!(parsed["notify"][0].as_str(), Some(special));
        assert_eq!(parsed["notify"][1].as_str(), Some("codex"));
        assert!(merge_codex(&new, exe, EXE, true).is_none());
        assert!(merge_codex("notify = ['my-script']\n", exe, EXE, true).is_none());
        let removed = merge_codex(&new, exe, EXE, false).unwrap();
        assert!(!removed.contains("notify"));
        assert!(merge_codex("notify = ['my-script']\n", exe, EXE, false).is_none());
    }
}
