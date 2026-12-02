// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 vistalba (Rust port)
//! Case specifications (`app-cases/<kind>/<name>.toml`).

use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// Run the binary, capture stdout/stderr/exit code. For argument errors.
    Cli,
    /// Start udpxy as a server, then run `steps` against it.
    Server,
    /// Run udpxrec, feed multicast via `steps`, capture exit code and output file.
    Rec,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Spec {
    pub kind: Kind,
    /// argv[0] the binary is started with: `udpxy` or `udpxrec`.
    #[serde(default = "default_app")]
    pub app: String,
    /// Arguments; `{PORT}` = HTTP port chosen by the harness, `{OUT}` = output file (rec).
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub steps: Vec<Step>,
    /// rec: create `{OUT}` with junk before starting (overwrite test).
    #[serde(default)]
    pub precreate_out: bool,
    /// Free text: what the case covers.
    #[serde(default)]
    pub note: String,
}

fn default_app() -> String {
    "udpxy".to_owned()
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "op", rename_all = "lowercase", deny_unknown_fields)]
pub enum Step {
    /// Send `raw`, read the whole response until the server closes (or timeout).
    Request {
        raw: String,
    },
    /// Send `raw`, read only the response header, keep the connection as `id`.
    Open {
        id: String,
        raw: String,
    },
    /// Send `count` datagrams of `payload` to `group:port` via 127.0.0.1.
    Send {
        group: String,
        port: u16,
        payload: String,
        count: u32,
        #[serde(default = "default_interval")]
        interval_ms: u64,
    },
    /// Read from connection `id` until it is idle for `idle_ms`; record length + sha256.
    Drain {
        id: String,
        #[serde(default = "default_idle")]
        idle_ms: u64,
    },
    /// Close connection `id`.
    Close {
        id: String,
    },
    Sleep {
        ms: u64,
    },
    /// Send `parts` one after another with `delay_ms` pauses on one
    /// connection, then read the whole response (request split over packets).
    Split {
        parts: Vec<String>,
        #[serde(default = "default_interval")]
        delay_ms: u64,
    },
}

fn default_interval() -> u64 {
    2
}

fn default_idle() -> u64 {
    600
}

pub struct Case {
    pub name: String,
    pub spec_path: PathBuf,
    pub spec: Spec,
}

impl Case {
    pub fn expected_path(&self) -> PathBuf {
        self.spec_path.with_extension("expected")
    }
}

/// Load all cases below `dir`, sorted by path. `filter` matches against `kind/name`.
pub fn load_all(dir: &Path, filter: Option<&str>) -> Result<Vec<Case>, String> {
    let mut paths = Vec::new();
    collect(dir, &mut paths)?;
    paths.sort();
    let mut cases = Vec::new();
    for p in paths {
        let rel = p
            .strip_prefix(dir)
            .map_err(|e| e.to_string())?
            .with_extension("");
        let name = rel.to_string_lossy().into_owned();
        if let Some(f) = filter {
            if !name.contains(f) {
                continue;
            }
        }
        let text = std::fs::read_to_string(&p).map_err(|e| format!("{}: {e}", p.display()))?;
        let spec: Spec = toml::from_str(&text).map_err(|e| format!("{}: {e}", p.display()))?;
        cases.push(Case {
            name,
            spec_path: p,
            spec,
        });
    }
    Ok(cases)
}

fn collect(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    let rd = std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    for entry in rd {
        let path = entry.map_err(|e| e.to_string())?.path();
        if path.is_dir() {
            collect(&path, out)?;
        } else if path.extension().is_some_and(|e| e == "toml") {
            out.push(path);
        }
    }
    Ok(())
}
