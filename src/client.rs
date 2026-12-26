//! The window's end of the helper: started once, as root, through sudo when
//! that needs no password (Eclipse FreeBSD's live system), else pkexec,
//! which asks for an administrator's password through the polkit agent.

use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use eclipse_partitions::{Disk, parse_list};

pub struct Helper {
    _child: Child,
    stdin: ChildStdin,
    out: BufReader<ChildStdout>,
}

/// The helper: beside this program (a build), else where it's installed.
fn helper_path() -> PathBuf {
    let here = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.join("eclipse-partitions-helper")));
    match here {
        Some(p) if p.is_file() => p,
        _ => PathBuf::from("/usr/local/libexec/eclipse-partitions-helper"),
    }
}

impl Helper {
    pub fn start() -> Result<Helper, String> {
        let path = helper_path();
        let mut last = String::from("no way to run it as root");
        for (cmd, args) in [("sudo", vec!["-n"]), ("pkexec", vec![])] {
            let child = Command::new(cmd).args(&args).arg(&path).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn();
            let Ok(mut child) = child else { continue };
            let stdin = child.stdin.take().expect("piped");
            let out = BufReader::new(child.stdout.take().expect("piped"));
            let mut h = Helper { _child: child, stdin, out };
            // Started (not refused by sudo or the password dialog).
            match h.call("list") {
                Ok(_) => return Ok(h),
                Err(e) => last = format!("{cmd}: {e}"),
            }
        }
        Err(format!("The partitions are root's to change, and the helper could not start as root ({last})."))
    }

    /// One request; its lines, or why it failed.
    pub fn call(&mut self, request: &str) -> Result<Vec<String>, String> {
        writeln!(self.stdin, "{request}").and_then(|_| self.stdin.flush()).map_err(|e| e.to_string())?;
        let mut lines = Vec::new();
        loop {
            let mut line = String::new();
            if self.out.read_line(&mut line).map_err(|e| e.to_string())? == 0 {
                return Err("the helper stopped".into());
            }
            let line = line.trim_end_matches('\n');
            if line == "@ok" {
                return Ok(lines);
            }
            if let Some(why) = line.strip_prefix("@error ") {
                return Err(why.to_owned());
            }
            lines.push(line.to_owned());
        }
    }

    pub fn disks(&mut self) -> Result<Vec<Disk>, String> {
        self.call("list").map(|l| parse_list(&l))
    }
}

/// A request's line: its words, tab-separated.
pub fn request(words: &[&str]) -> String {
    words.iter().map(|w| eclipse_partitions::field(w)).collect::<Vec<_>>().join("\t")
}
