//! Minimal git config (INI subset) + user identity resolution.

use crate::error::{Error, Result};
use crate::object::Signature;
use crate::util::atomic_write;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Default)]
pub struct ConfigFile {
    /// (section, subsection, key, value); section and key lowercased.
    pub entries: Vec<(String, Option<String>, String, String)>,
}

impl ConfigFile {
    pub fn parse(text: &str) -> ConfigFile {
        let mut entries = Vec::new();
        let mut section = String::new();
        let mut subsection: Option<String> = None;
        for raw in text.lines() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
                continue;
            }
            if line.starts_with('[') && line.ends_with(']') {
                let inner = &line[1..line.len() - 1];
                if let Some(q) = inner.find('"') {
                    section = inner[..q].trim().to_ascii_lowercase();
                    let sub = inner[q + 1..].trim_end_matches('"').to_string();
                    subsection = Some(sub);
                } else {
                    section = inner.trim().to_ascii_lowercase();
                    subsection = None;
                }
                continue;
            }
            if let Some(eq) = line.find('=') {
                let key = line[..eq].trim().to_ascii_lowercase();
                let mut val = line[eq + 1..].trim().to_string();
                if val.len() >= 2 && val.starts_with('"') && val.ends_with('"') {
                    val = val[1..val.len() - 1].to_string();
                }
                entries.push((section.clone(), subsection.clone(), key, val));
            } else {
                // boolean shorthand: "bare"
                entries.push((
                    section.clone(),
                    subsection.clone(),
                    line.to_ascii_lowercase(),
                    "true".to_string(),
                ));
            }
        }
        ConfigFile { entries }
    }

    pub fn read(path: &Path) -> Result<ConfigFile> {
        if !path.is_file() {
            return Ok(ConfigFile::default());
        }
        Ok(ConfigFile::parse(&fs::read_to_string(path)?))
    }

    pub fn get(&self, section: &str, subsection: Option<&str>, key: &str) -> Option<String> {
        let sec = section.to_ascii_lowercase();
        let k = key.to_ascii_lowercase();
        for (s, sub, kk, v) in &self.entries {
            if s == &sec && kk == &k {
                match (sub.as_deref(), subsection) {
                    (Some(a), Some(b)) if a == b => return Some(v.clone()),
                    (None, None) => return Some(v.clone()),
                    _ => {}
                }
            }
        }
        None
    }

    pub fn set(&mut self, section: &str, subsection: Option<&str>, key: &str, value: &str) {
        let sec = section.to_ascii_lowercase();
        let k = key.to_ascii_lowercase();
        for (s, sub, kk, v) in self.entries.iter_mut() {
            if s == &sec && kk == &k && sub.as_deref() == subsection {
                *v = value.to_string();
                return;
            }
        }
        self.entries.push((
            sec,
            subsection.map(|s| s.to_string()),
            k,
            value.to_string(),
        ));
    }

    /// Remove an entry; true when something was removed.
    pub fn remove(&mut self, section: &str, subsection: Option<&str>, key: &str) -> bool {
        let sec = section.to_ascii_lowercase();
        let k = key.to_ascii_lowercase();
        let before = self.entries.len();
        self.entries.retain(|(s, sub, kk, _)| {
            !(s == &sec && kk == &k && sub.as_deref() == subsection)
        });
        before != self.entries.len()
    }

    pub fn serialize(&self) -> String {
        let mut out = String::new();
        let mut groups: Vec<(String, Option<String>)> = Vec::new();
        for (s, sub, _, _) in &self.entries {
            let g = (s.clone(), sub.clone());
            if !groups.contains(&g) {
                groups.push(g);
            }
        }
        for (s, sub) in groups {
            match &sub {
                Some(ss) => out.push_str(&format!("[{} \"{}\"]\n", s, ss)),
                None => out.push_str(&format!("[{}]\n", s)),
            }
            for (sec, ssub, k, v) in &self.entries {
                if sec == &s && ssub == &sub {
                    out.push_str(&format!("\t{} = {}\n", k, v));
                }
            }
        }
        out
    }

    pub fn write(&self, path: &Path) -> Result<()> {
        atomic_write(path, self.serialize().as_bytes())
    }
}

pub fn global_config_path() -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".to_string());
    PathBuf::from(home).join(".gitconfig")
}

/// Author identity for a new commit.
pub fn author(repo_config: &ConfigFile) -> Result<Signature> {
    let global = ConfigFile::read(&global_config_path())?;
    let name = std::env::var("GIT_AUTHOR_NAME")
        .ok()
        .or_else(|| repo_config.get("user", None, "name"))
        .or_else(|| global.get("user", None, "name"))
        .or_else(|| std::env::var("GIT_COMMITTER_NAME").ok())
        .ok_or_else(|| Error::msg(
            "author identity unknown: set user.name in config or GIT_AUTHOR_NAME",
        ))?;
    let email = std::env::var("GIT_AUTHOR_EMAIL")
        .ok()
        .or_else(|| repo_config.get("user", None, "email"))
        .or_else(|| global.get("user", None, "email"))
        .or_else(|| std::env::var("GIT_COMMITTER_EMAIL").ok())
        .ok_or_else(|| Error::msg(
            "author email unknown: set user.email in config or GIT_AUTHOR_EMAIL",
        ))?;
    let (time, tz) = date_env("GIT_AUTHOR_DATE")?;
    Ok(Signature {
        name,
        email,
        time,
        tz_offset: tz,
    })
}

/// Committer identity for a new commit / reflog line.
pub fn committer(repo_config: &ConfigFile) -> Result<Signature> {
    let global = ConfigFile::read(&global_config_path())?;
    let name = std::env::var("GIT_COMMITTER_NAME")
        .ok()
        .or_else(|| repo_config.get("user", None, "name"))
        .or_else(|| global.get("user", None, "name"))
        .or_else(|| std::env::var("GIT_AUTHOR_NAME").ok())
        .ok_or_else(|| Error::msg(
            "committer identity unknown: set user.name in config or GIT_COMMITTER_NAME",
        ))?;
    let email = std::env::var("GIT_COMMITTER_EMAIL")
        .ok()
        .or_else(|| repo_config.get("user", None, "email"))
        .or_else(|| global.get("user", None, "email"))
        .or_else(|| std::env::var("GIT_AUTHOR_EMAIL").ok())
        .ok_or_else(|| Error::msg(
            "committer email unknown: set user.email in config or GIT_COMMITTER_EMAIL",
        ))?;
    let (time, tz) = date_env("GIT_COMMITTER_DATE")?;
    Ok(Signature {
        name,
        email,
        time,
        tz_offset: tz,
    })
}

/// GIT_*_DATE in raw format ("@<epoch> +0500" or "<epoch> +0500"), else now.
fn date_env(var: &str) -> Result<(i64, i32)> {
    match std::env::var(var) {
        Ok(s) if !s.trim().is_empty() => parse_raw_date(&s),
        _ => Ok(crate::systime::now_with_local_offset()),
    }
}

pub fn parse_raw_date(s: &str) -> Result<(i64, i32)> {
    let s = s.trim().trim_start_matches('@');
    let mut it = s.split_whitespace();
    let t: i64 = it
        .next()
        .and_then(|x| x.parse().ok())
        .ok_or_else(|| Error::msg(format!("bad raw date {:?}", s)))?;
    let tz = match it.next() {
        Some(z) => crate::dates::parse_tz(z)?,
        None => 0,
    };
    Ok((t, tz))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_and_get() {
        let text = "[core]\n\tbare = false\n[remote \"origin\"]\n\turl = ../hello.git\n\tfetch = +refs/heads/*:refs/remotes/origin/*\n";
        let c = ConfigFile::parse(text);
        assert_eq!(c.get("core", None, "bare").unwrap(), "false");
        assert_eq!(c.get("remote", Some("origin"), "url").unwrap(), "../hello.git");
        assert_eq!(c.get("remote", Some("other"), "url"), None);
        assert_eq!(c.get("core", None, "missing"), None);
    }

    #[test]
    fn set_and_serialize_roundtrip() {
        let mut c = ConfigFile::default();
        c.set("core", None, "bare", "false");
        c.set("remote", Some("origin"), "url", "../hello.git");
        c.set("core", None, "bare", "true");
        let text = c.serialize();
        let back = ConfigFile::parse(&text);
        assert_eq!(back.get("core", None, "bare").unwrap(), "true");
        assert_eq!(
            back.get("remote", Some("origin"), "url").unwrap(),
            "../hello.git"
        );
    }

    #[test]
    fn raw_date() {
        assert_eq!(parse_raw_date("@1732640000 +0500").unwrap(), (1732640000, 300));
        assert_eq!(parse_raw_date("1732640000 -0330").unwrap(), (1732640000, -210));
    }
}
