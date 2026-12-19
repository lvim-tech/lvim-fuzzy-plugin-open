//! "Open with…": the programs a file can be opened with (`want = "choices"`), and making one of them the default for the
//! file's extension (`want = "set_default"`), written into the shared override file with its comments kept.
//!
//! The list: the program that opens the file now (marked), the command engines a type group of the file names, the desktop's
//! applications for the file's MIME type (`mimeapps.list`, `mimeinfo.cache` under the XDG directories; not the ones
//! that need a terminal), the tool's editor and the desktop's opener. Each program once.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

/// One program the file can be opened with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Choice {
    /// The engine name a default is written under (`mpv`, `org-gnome-totem`, `editor`).
    pub engine: String,
    /// What the list shows (`mpv Media Player`).
    pub label: String,
    /// The command line with `{}` for the file; None for the tool's own editor.
    pub command: Option<String>,
    /// Where it comes from: `config`, `desktop`, `builtin`.
    pub source: &'static str,
}

/// The answer to `want = "choices"`.
pub fn choices(path: &Path, cfg: &Value) -> Value {
    let now = lvim_fuzzy_plugin::types::engine_for(path, cfg).map(|(_, e)| e);
    let info = lvim_fuzzy_plugin::FileInfo::of(path);
    let mime = lvim_fuzzy_plugin::types::mime_of(path, &info.ext);
    let wanted = engines_of(cfg, &info, &mime);
    let list = gather(cfg, &wanted, &mime, &desktop_dirs(), &config_home());
    let items: Vec<Value> = list
        .iter()
        .map(|c| {
            let default = now.as_deref() == Some(c.engine.as_str())
                || (now.as_deref() == Some("system") && c.command.as_deref() == Some("xdg-open {}"));
            json!({"engine": c.engine, "label": c.label, "command": c.command, "source": c.source, "default": default})
        })
        .collect();
    // the one that opens it now first
    let (mut first, rest): (Vec<Value>, Vec<Value>) = items.into_iter().partition(|v| v["default"] == true);
    first.extend(rest);
    json!({"op": "choices", "mime": mime, "ext": info.ext, "items": first})
}

/// The engines of every type group the file belongs to (not only the one that wins): the configuration's programs
/// for this kind of file.
fn engines_of(cfg: &Value, info: &lvim_fuzzy_plugin::FileInfo, mime: &str) -> HashSet<String> {
    lvim_fuzzy_plugin::types::groups(cfg)
        .into_iter()
        .filter(|g| {
            g.ext.as_ref().is_none_or(|v| v.iter().any(|e| e == "*" || *e == info.ext))
                && g.names.as_ref().is_none_or(|v| v.contains(&info.name))
                && g.kind.as_ref().is_none_or(|v| v.contains(&info.kind))
                && g.mime.as_ref().is_none_or(|v| !mime.is_empty() && v.iter().any(|p| lvim_fuzzy_plugin::types::mime_matches(p, mime)))
        })
        .map(|g| g.engine)
        .collect()
}

/// Every program for a file of `mime`, each once (by its command), in the order the list shows them. Of the
/// configuration's engines only those in `wanted` (a type group of the file names them).
pub fn gather(cfg: &Value, wanted: &HashSet<String>, mime: &str, data_dirs: &[PathBuf], config_home: &Path) -> Vec<Choice> {
    let mut out: Vec<Choice> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut push = |c: Choice, out: &mut Vec<Choice>| {
        let key = c.command.clone().unwrap_or_else(|| format!("<{}>", c.engine));
        if seen.insert(key) {
            out.push(c);
        }
    };
    let apps = desktop_apps(mime, data_dirs, config_home);
    // the engines of the configuration whose program is there (one made from a desktop app keeps the app's name)
    if let Some(engines) = cfg["engines"].as_object() {
        for (name, e) in engines.iter().filter(|(n, _)| wanted.contains(*n)) {
            let Some(cmd) = e["command"].as_str().filter(|c| !c.trim().is_empty()) else { continue };
            if e["kind"].as_str().unwrap_or("command") != "command" {
                continue;
            }
            if !lvim_fuzzy_plugin::have(cmd.split_whitespace().next().unwrap_or("")) {
                continue;
            }
            let label = apps.iter().find(|a| a.command.as_deref() == Some(cmd)).map_or_else(|| name.clone(), |a| a.label.clone());
            push(Choice { engine: name.clone(), label, command: Some(cmd.to_string()), source: "config" }, &mut out);
        }
    }
    for c in apps {
        push(c, &mut out);
    }
    push(Choice { engine: "editor".into(), label: "the editor".into(), command: None, source: "builtin" }, &mut out);
    if lvim_fuzzy_plugin::have("xdg-open") {
        push(Choice { engine: "system".into(), label: "the desktop's default (xdg-open)".into(), command: Some("xdg-open {}".into()), source: "builtin" }, &mut out);
    }
    out
}

/// The XDG data directories, the user's first: where `applications/` are.
pub fn desktop_dirs() -> Vec<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    let mut v = vec![std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).unwrap_or_else(|| home.join(".local/share"))];
    let sys = std::env::var("XDG_DATA_DIRS").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    v.extend(sys.split(':').filter(|s| !s.is_empty()).map(PathBuf::from));
    v
}

fn config_home() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default().join(".config"))
}

/// The desktop's applications for `mime`: the user's default first (`mimeapps.list`), then the ones added there,
/// then every one that says it opens the type (`mimeinfo.cache`); minus the removed ones.
fn desktop_apps(mime: &str, data_dirs: &[PathBuf], config_home: &Path) -> Vec<Choice> {
    if mime.is_empty() {
        return Vec::new();
    }
    let mut ids: Vec<String> = Vec::new();
    let mut removed: HashSet<String> = HashSet::new();
    let mut lists = vec![config_home.join("mimeapps.list")];
    lists.extend(data_dirs.iter().map(|d| d.join("applications/mimeapps.list")));
    for section in ["Default Applications", "Added Associations"] {
        for l in &lists {
            ids.extend(ini_list(l, section, mime));
        }
    }
    for l in &lists {
        removed.extend(ini_list(l, "Removed Associations", mime));
    }
    for d in data_dirs {
        ids.extend(ini_list(&d.join("applications/mimeinfo.cache"), "MIME Cache", mime));
    }
    let mut seen = HashSet::new();
    ids.into_iter()
        .filter(|id| !removed.contains(id) && seen.insert(id.clone()))
        .filter_map(|id| {
            let file = data_dirs.iter().map(|d| d.join("applications").join(&id)).find(|f| f.is_file())?;
            desktop_entry(&id, &file)
        })
        .collect()
}

/// The `;`-separated values of `key` in `[section]` of an INI-like file.
fn ini_list(file: &Path, section: &str, key: &str) -> Vec<String> {
    let Ok(text) = std::fs::read_to_string(file) else { return Vec::new() };
    let mut inside = false;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            inside = line == format!("[{section}]");
            continue;
        }
        if inside && let Some((k, v)) = line.split_once('=') && k.trim() == key {
            return v.split(';').map(str::trim).filter(|s| !s.is_empty()).map(str::to_string).collect();
        }
    }
    Vec::new()
}

/// A `.desktop` file as a choice: its name and its command (the field codes turned into `{}`); None when it needs a
/// terminal, is hidden, or its program is not there.
fn desktop_entry(id: &str, file: &Path) -> Option<Choice> {
    let text = std::fs::read_to_string(file).ok()?;
    let (mut name, mut exec, mut try_exec) = (None, None, None);
    let mut inside = false;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            inside = line == "[Desktop Entry]";
            continue;
        }
        if !inside {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else { continue };
        match k.trim() {
            "Name" => name = Some(v.trim().to_string()),
            "Exec" => exec = Some(v.trim().to_string()),
            "TryExec" => try_exec = Some(v.trim().to_string()),
            "Terminal" | "Hidden" if v.trim() == "true" => return None,
            _ => {}
        }
    }
    let command = exec_to_command(&exec?)?;
    let prog = try_exec.unwrap_or_else(|| command.split_whitespace().next().unwrap_or("").to_string());
    if !lvim_fuzzy_plugin::have(&prog) {
        return None;
    }
    let stem = id.trim_end_matches(".desktop");
    Some(Choice { engine: engine_name(stem), label: name.unwrap_or_else(|| stem.to_string()), command: Some(command), source: "desktop" })
}

/// A desktop `Exec` line as a command with `{}` for the file: the first file / URL code becomes `{}`, the others go;
/// with none the file is appended (as `expand` does).
pub fn exec_to_command(exec: &str) -> Option<String> {
    let mut out = Vec::new();
    let mut file = false;
    for w in exec.split_whitespace() {
        match w {
            "%f" | "%F" | "%u" | "%U" => {
                if !file {
                    out.push("{}".to_string());
                    file = true;
                }
            }
            "%i" | "%c" | "%k" | "%d" | "%D" | "%n" | "%N" | "%v" | "%m" => {}
            w => {
                let w = w.replace("%f", "{}").replace("%u", "{}").replace("%%", "%");
                file |= w.contains("{}");
                out.push(w);
            }
        }
    }
    (!out.is_empty()).then(|| out.join(" "))
}

/// An engine name from a desktop id: `desktop-` and the id in lower case, anything else than a letter, a digit or `-` / `_`
/// as `-` (`desktop-mpv`: never the name of an engine of the user's own, which a default would then overwrite).
fn engine_name(id: &str) -> String {
    let id: String = id.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c.to_ascii_lowercase() } else { '-' }).collect();
    format!("desktop-{id}")
}

/// The answer to `want = "set_default"`: the type group of the file's extension (its name when it has none) gets
/// `engine`, and a command engine its definition, in the shared override file `ctx.override`.
pub fn set_default(path: &Path, ctx: &Value) -> Result<Value, String> {
    let engine = ctx["engine"].as_str().filter(|e| !e.is_empty()).ok_or("no `engine`")?;
    let file = ctx["override"]
        .as_str()
        .map(PathBuf::from)
        .unwrap_or_else(|| lvim_fuzzy_plugin::default_root().join("lvim-fuzzy-plugin-open.toml"));
    let info = lvim_fuzzy_plugin::FileInfo::of(path);
    let (group, key, value) =
        if info.ext.is_empty() { (format!("name-{}", info.name), "name", info.name.clone()) } else { (format!("ext-{}", info.ext), "ext", info.ext.clone()) };
    // an engine the configuration has already (the user's own, from any layer) is used as it is, not defined again
    let known = ctx["config"]["engines"].get(engine).is_some();
    let command = ctx["command"].as_str().filter(|c| !c.is_empty() && !known);
    let text = std::fs::read_to_string(&file).unwrap_or_default();
    let new = write_default(&text, &group, key, &value, engine, command)?;
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    std::fs::write(&file, new).map_err(|e| format!("{}: {e}", file.display()))?;
    Ok(json!({"op": "done", "file": file, "group": group, "engine": engine}))
}

/// `text` (a TOML file) with `[types.<group>]` = { `key` = [value], engine, priority = 100 } and, for a command,
/// `[engines.<engine>]` = { kind = "command", command }; everything else (comments too) as it was.
pub fn write_default(text: &str, group: &str, key: &str, value: &str, engine: &str, command: Option<&str>) -> Result<String, String> {
    use toml_edit::{Array, DocumentMut, Item, Table, value as v};
    let mut doc: DocumentMut = text.parse().map_err(|e| format!("the override file does not read: {e}"))?;
    let section = |doc: &mut DocumentMut, name: &str| -> Result<(), String> {
        let item = doc.entry(name).or_insert_with(|| {
            let mut t = Table::new();
            t.set_implicit(true);
            Item::Table(t)
        });
        item.as_table_mut().map(|_| ()).ok_or_else(|| format!("`{name}` in the override file is not a table"))
    };
    section(&mut doc, "types")?;
    let mut g = Table::new();
    let mut a = Array::new();
    a.push(value);
    g[key] = v(a);
    g["engine"] = v(engine);
    // over a group of the same files that names a MIME type or a list of extensions
    g["priority"] = v(100);
    doc["types"][group] = Item::Table(g);
    if let Some(cmd) = command.filter(|_| !matches!(engine, "editor" | "system" | "host")) {
        section(&mut doc, "engines")?;
        let mut e = Table::new();
        e["kind"] = v("command");
        e["command"] = v(cmd);
        doc["engines"][engine] = Item::Table(e);
    }
    Ok(doc.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_exec_lines_become_commands() {
        assert_eq!(exec_to_command("mpv --player-operation-mode=pseudo-gui -- %U").as_deref(), Some("mpv --player-operation-mode=pseudo-gui -- {}"));
        assert_eq!(exec_to_command("vlc --started-from-file %U %F").as_deref(), Some("vlc --started-from-file {}"));
        assert_eq!(exec_to_command("gimp-2.10 %i %U").as_deref(), Some("gimp-2.10 {}"));
        assert_eq!(exec_to_command("nomacs").as_deref(), Some("nomacs"));
        assert_eq!(exec_to_command("").as_deref(), None);
    }

    #[test]
    fn a_default_is_written_with_the_comments_kept() {
        let before = "# Settings every tool shares.\n# Video goes to mpv.\n[types.video]\nmime   = [\"video/*\"]\nengine = \"mpv\"\n\n[engines.mpv]\nkind    = \"command\"\ncommand = \"mpv {}\"\n";
        let after = write_default(before, "ext-m4a", "ext", "m4a", "sh", Some("sh -c 'echo {}'")).unwrap();
        assert!(after.starts_with("# Settings every tool shares.\n# Video goes to mpv.\n[types.video]"), "{after}");
        let t: toml::Table = toml::from_str(&after).unwrap();
        assert_eq!(t["types"]["ext-m4a"]["ext"][0].as_str(), Some("m4a"));
        assert_eq!(t["types"]["ext-m4a"]["engine"].as_str(), Some("sh"));
        assert_eq!(t["types"]["video"]["engine"].as_str(), Some("mpv"), "the other groups stay");
        assert_eq!(t["engines"]["sh"]["command"].as_str(), Some("sh -c 'echo {}'"));
        // written again: replaced, not added twice
        let again = write_default(&after, "ext-m4a", "ext", "m4a", "editor", None).unwrap();
        assert_eq!(again.matches("[types.ext-m4a]").count(), 1, "{again}");
        let t: toml::Table = toml::from_str(&again).unwrap();
        assert_eq!(t["types"]["ext-m4a"]["engine"].as_str(), Some("editor"));
        // an empty file: the tables are made
        let fresh: toml::Table = toml::from_str(&write_default("", "ext-x", "ext", "x", "editor", None).unwrap()).unwrap();
        assert_eq!(fresh["types"]["ext-x"]["engine"].as_str(), Some("editor"));
    }

    #[test]
    fn an_engine_of_the_users_own_is_not_overwritten() {
        let d = lvim_fuzzy_plugin::testutil::TempDir::new("lvim-fuzzy-plugin-open", "own-engine");
        let (f, over) = (d.join("a.m4a"), d.join("open.toml"));
        std::fs::write(&f, "x").unwrap();
        let mine = "[engines.mpv]\nkind    = \"command\"\ncommand = \"mpv {}\"\n";
        std::fs::write(&over, mine).unwrap();
        let ctx = json!({"engine": "mpv", "command": "mpv --other {}", "override": over, "config": {"engines": {"mpv": {"command": "mpv {}"}}}});
        set_default(&f, &ctx).unwrap();
        let after = std::fs::read_to_string(&over).unwrap();
        assert!(after.starts_with(mine), "{after}");
        assert!(after.contains("[types.ext-m4a]") && !after.contains("--other"), "{after}");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn the_written_default_wins_over_a_mime_group() {
        let d = lvim_fuzzy_plugin::testutil::TempDir::new("lvim-fuzzy-plugin-open", "default-wins");
        let f = d.join("a.m4a");
        std::fs::write(&f, "x").unwrap();
        let text = write_default("[types.audio]\nmime = [\"audio/*\"]\nengine = \"other\"\n", "ext-m4a", "ext", "m4a", "sh", Some("sh")).unwrap();
        let t: toml::Table = toml::from_str(&text).unwrap();
        let cfg = serde_json::to_value(&t).unwrap();
        assert_eq!(lvim_fuzzy_plugin::types::engine_for(&f, &cfg).map(|x| x.1).as_deref(), Some("sh"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn the_desktop_apps_of_a_type_are_listed_default_first() {
        let d = lvim_fuzzy_plugin::testutil::TempDir::new("lvim-fuzzy-plugin-open", "desktop");
        let (data, conf) = (d.join("data"), d.join("conf"));
        std::fs::create_dir_all(data.join("applications")).unwrap();
        std::fs::create_dir_all(&conf).unwrap();
        let app = |id: &str, body: &str| std::fs::write(data.join("applications").join(id), format!("[Desktop Entry]\n{body}\n")).unwrap();
        // `sh` is on every PATH: stand-ins for players
        app("one.desktop", "Name=One\nExec=sh -c one %U");
        app("two.desktop", "Name=Two\nExec=sh -c two %f");
        app("term.desktop", "Name=Term\nExec=sh %f\nTerminal=true");
        app("gone.desktop", "Name=Gone\nExec=no-such-program-here %f");
        std::fs::write(data.join("applications/mimeinfo.cache"), "[MIME Cache]\naudio/mp4=one.desktop;two.desktop;term.desktop;gone.desktop;\n").unwrap();
        std::fs::write(conf.join("mimeapps.list"), "[Default Applications]\naudio/mp4=two.desktop;\n").unwrap();
        let list = gather(&json!({}), &HashSet::new(), "audio/mp4", std::slice::from_ref(&data), &conf);
        let names: Vec<&str> = list.iter().map(|c| c.label.as_str()).collect();
        assert_eq!(&names[..2], ["Two", "One"], "{names:?}");
        assert!(!names.contains(&"Term") && !names.contains(&"Gone"), "{names:?}");
        assert_eq!(list[0].command.as_deref(), Some("sh -c two {}"));
        assert_eq!(list[0].engine, "desktop-two");
        assert!(list.iter().any(|c| c.engine == "editor" && c.command.is_none()));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_configured_program_is_listed_only_for_its_own_files() {
        let cfg = json!({
            "types": {"video": {"mime": ["video/*"], "engine": "player"}, "docs": {"ext": ["doc"], "engine": "writer"}},
            "engines": {"player": {"kind": "command", "command": "sh -c play {}"}, "writer": {"kind": "command", "command": "sh -c write {}"}}
        });
        let info = |name: &str, ext: &str| lvim_fuzzy_plugin::FileInfo { name: name.into(), ext: ext.into(), kind: "binary".into(), mime: None };
        let doc = engines_of(&cfg, &info("a.doc", "doc"), "application/msword");
        assert_eq!(doc, HashSet::from(["writer".to_string()]));
        let list = gather(&cfg, &doc, "", &[], Path::new("/nonexistent"));
        assert!(list.iter().any(|c| c.engine == "writer"));
        assert!(!list.iter().any(|c| c.engine == "player"), "{list:?}");
        assert_eq!(engines_of(&cfg, &info("a.mp4", "mp4"), "video/mp4"), HashSet::from(["player".to_string()]));
    }
}
