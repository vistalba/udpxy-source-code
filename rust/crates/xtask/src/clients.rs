// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 vistalba (Rust port)
//! `cargo xtask clients [IMAGE]`: real players and engines against udpxy
//! (modern mode).
//!
//! A real H.264/AAC MPEG-TS stream (ffmpeg test source) is sent to two
//! multicast groups on loopback (plain TS and RTP/MPEG-TS). The clients the
//! users run, or their engines, then play it through udpxy:
//! ffprobe/ffmpeg (Jellyfin and Plex use ffmpeg-based engines), VLC (libVLC,
//! also VLC for iOS), iOS AppleCoreMedia request headers, HEAD probes (Plex,
//! Infuse) and a headless browser for the status page.
//!
//! Needs ffmpeg and ffprobe; VLC (`cvlc`) and Chrome/Chromium are optional.

use crate::util::{self, Checks, ensure, run};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

const PORT: u16 = 4570;
const TS: &str = "239.10.30.1:7300";
const RTP: &str = "239.10.30.2:7301";
const NAME: &str = "udpxy-client-matrix";

/// Child processes and the container, stopped on drop.
struct Guard {
    children: Vec<Child>,
    container: bool,
    work: PathBuf,
}

impl Drop for Guard {
    fn drop(&mut self) {
        for c in &mut self.children {
            let _ = c.kill();
            let _ = c.wait();
        }
        if self.container {
            let _ = util::docker(&["rm", "-f", NAME]).output();
        }
        let _ = std::fs::remove_dir_all(&self.work);
    }
}

fn which(cmd: &str) -> Option<PathBuf> {
    std::env::var_os("PATH")?
        .to_string_lossy()
        .split(':')
        .map(|d| Path::new(d).join(cmd))
        .find(|p| p.is_file())
}

fn base(path: &str) -> String {
    format!("http://127.0.0.1:{PORT}{path}")
}

/// ffprobe finds both an H.264 and an AAC stream in `input`.
fn has_av(input: &str) -> Result<(), String> {
    let out = run(Command::new("ffprobe").args([
        "-v",
        "error",
        "-rw_timeout",
        "8000000",
        "-show_entries",
        "stream=codec_name",
        "-of",
        "csv=p=0",
        input,
    ]))?;
    ensure(out.contains("h264") && out.contains("aac"), || {
        format!("streams: {out}")
    })
}

fn source(format: &str, url: &str) -> Result<Child, String> {
    Command::new("ffmpeg")
        .args(["-hide_banner", "-loglevel", "error", "-re"])
        .args(["-f", "lavfi", "-i", "testsrc=size=640x360:rate=25"])
        .args(["-f", "lavfi", "-i", "sine=frequency=440:sample_rate=48000"])
        .args([
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-tune",
            "zerolatency",
            "-g",
            "25",
        ])
        .args(["-c:a", "aac", "-b:a", "96k", "-t", "120", "-f", format, url])
        .stdin(Stdio::null())
        .spawn()
        .map_err(|e| format!("ffmpeg: {e}"))
}

fn run_matrix(image: Option<&str>, g: &mut Guard) -> Result<(), String> {
    let opts = format!("-T -a 127.0.0.1 -p {PORT} -m 127.0.0.1 -c 20");
    match image {
        Some(img) => {
            let _ = util::docker(&["rm", "-f", NAME]).output();
            run(&mut util::docker(&[
                "run",
                "-d",
                "--name",
                NAME,
                "--network",
                "host",
                "-e",
                &format!("UDPXY_OPTS={opts}"),
                img,
            ]))?;
            g.container = true;
        }
        None => {
            let bin = util::root().join("target/release/udpxy");
            let c = Command::new(bin)
                .args(opts.split_whitespace())
                .spawn()
                .map_err(|e| format!("udpxy: {e}"))?;
            g.children.push(c);
        }
    }
    util::wait_port(PORT, Duration::from_secs(5))?;
    g.children.push(source(
        "mpegts",
        &format!("udp://{TS}?localaddr=127.0.0.1&ttl=1&pkt_size=1316"),
    )?);
    g.children.push(source(
        "rtp_mpegts",
        &format!("rtp://{RTP}?localaddr=127.0.0.1&ttl=1&pkt_size=1328"),
    )?);
    std::thread::sleep(Duration::from_secs(2));

    let w = g.work.clone();
    let wf = |n: &str| w.join(n).to_string_lossy().into_owned();
    let t = Duration::from_secs(4);
    let mut c = Checks::default();

    c.check("status page: HTTP/1.1 200, Content-Length, HTML", {
        util::get(PORT, "/status/", "", 1 << 20, t).and_then(|r| {
            ensure(
                r.head.starts_with("HTTP/1.1 200")
                    && r.header("Content-Length").is_some()
                    && String::from_utf8_lossy(&r.body).contains("udpxy status"),
                || r.head.clone(),
            )
        })
    });
    c.check(
        "HEAD stream: 200, Connection: close, no body (Plex/Infuse probe)",
        {
            let req = format!(
                "HEAD /udp/{TS}/ HTTP/1.1\r\nHost: x\r\nUser-Agent: PlexMediaServer/1.41\r\n\r\n"
            );
            util::http(PORT, &req, 1, t).and_then(|r| {
                ensure(
                    r.status() == 200
                        && r.header("Connection") == Some("close")
                        && r.body.is_empty(),
                    || r.head.clone(),
                )
            })
        },
    );
    c.check(
        "unknown path: 404",
        util::get(PORT, "/nope/", "", 1 << 16, t)
            .and_then(|r| ensure(r.status() == 404, || r.head.clone())),
    );
    c.check("POST: 405", {
        let req = "POST /status/ HTTP/1.1\r\nHost: x\r\nContent-Length: 0\r\n\r\n";
        util::http(PORT, req, 1 << 16, t).and_then(|r| ensure(r.status() == 405, || r.head.clone()))
    });

    c.check(
        "ffprobe /udp/ (TS): h264 + aac",
        has_av(&base(&format!("/udp/{TS}/"))),
    );
    c.check(
        "ffprobe /rtp/ (RTP/TS): h264 + aac",
        has_av(&base(&format!("/rtp/{RTP}/"))),
    );
    c.check(
        "Jellyfin pattern: ffmpeg -user_agent -reconnect, copy 5 s",
        {
            run(Command::new("ffmpeg")
                .args(["-hide_banner", "-loglevel", "error"])
                .args([
                    "-user_agent",
                    "Jellyfin-Server/10.10.3",
                    "-reconnect",
                    "1",
                    "-reconnect_streamed",
                    "1",
                ])
                .args([
                    "-i",
                    &base(&format!("/udp/{TS}/")),
                    "-t",
                    "5",
                    "-map",
                    "0",
                    "-c",
                    "copy",
                ])
                .args(["-f", "mpegts", "-y", &wf("jellyfin.ts")]))
            .and_then(|_| has_av(&wf("jellyfin.ts")))
        },
    );
    c.check(
        "two players on one channel at once (fan-out): both playable",
        {
            let url = base(&format!("/udp/{TS}/"));
            let start = |dst: String| {
                Command::new("ffmpeg")
                    .args(["-hide_banner", "-loglevel", "error", "-i", &url, "-t", "5"])
                    .args(["-map", "0", "-c", "copy", "-f", "mpegts", "-y", &dst])
                    .stdin(Stdio::null())
                    .spawn()
                    .map_err(|e| format!("ffmpeg: {e}"))
            };
            start(wf("p1.ts")).and_then(|mut a| {
                let b = start(wf("p2.ts"));
                let ra = a.wait().map_err(|e| e.to_string());
                let rb = b.and_then(|mut b| b.wait().map_err(|e| e.to_string()));
                ensure(
                    ra.is_ok_and(|s| s.success()) && rb.is_ok_and(|s| s.success()),
                    || "ffmpeg failed".to_owned(),
                )
                .and_then(|()| has_av(&wf("p1.ts")))
                .and_then(|()| has_av(&wf("p2.ts")))
            })
        },
    );
    c.check("Plex pattern: HEAD, then ffmpeg GET, decode 3 s", {
        let req = format!(
            "HEAD /udp/{TS}/ HTTP/1.1\r\nHost: x\r\nUser-Agent: PlexMediaServer/1.41.3\r\n\r\n"
        );
        util::http(PORT, &req, 1, t)
            .and_then(|r| ensure(r.status() == 200, || r.head.clone()))
            .and_then(|()| {
                run(Command::new("ffmpeg")
                    .args(["-hide_banner", "-loglevel", "error"])
                    .args(["-user_agent", "PlexMediaServer/1.41.3"])
                    .args([
                        "-i",
                        &base(&format!("/udp/{TS}/")),
                        "-t",
                        "3",
                        "-f",
                        "null",
                        "-",
                    ]))
                .map(|_| ())
            })
    });
    c.check("iOS AppleCoreMedia headers (Range: bytes=0-1): 200 + playable stream", {
        let extra = "X-Playback-Session-Id: 0F8C5E1A-2B3C-4D5E-8F90-1234567890AB\r\nRange: bytes=0-1\r\n\
                     Accept-Encoding: identity\r\n\
                     User-Agent: AppleCoreMedia/1.0.0.22A3354 (iPhone; U; CPU OS 18_0 like Mac OS X; en_us)\r\n";
        util::get(PORT, &format!("/udp/{TS}/"), extra, usize::MAX, t)
            .and_then(|r| {
                ensure(r.status() == 200 && r.body.len() >= 100_000, || {
                    format!("{} ({} bytes)", r.head, r.body.len())
                })?;
                std::fs::write(wf("ios.ts"), &r.body).map_err(|e| e.to_string())
            })
            .and_then(|()| has_av(&wf("ios.ts")))
    });

    if which("cvlc").is_some() {
        for (name, path, file) in [
            (
                "VLC (libVLC, as in VLC for iOS) /udp/",
                format!("/udp/{TS}/"),
                "vlc.ts",
            ),
            ("VLC /rtp/", format!("/rtp/{RTP}/"), "vlc-rtp.ts"),
        ] {
            c.check(
                name,
                vlc(&base(&path), &wf(file)).and_then(|()| has_av(&wf(file))),
            );
        }
    } else {
        println!("SKIP  VLC (cvlc not installed)");
    }

    match ["google-chrome", "chromium", "chromium-browser"]
        .iter()
        .find_map(|b| which(b))
    {
        Some(chrome) => c.check(
            "browser renders the status page",
            run(Command::new(chrome)
                .args([
                    "--headless=new",
                    "--no-sandbox",
                    "--disable-gpu",
                    "--dump-dom",
                ])
                .arg(base("/status/")))
            .and_then(|dom| {
                ensure(dom.contains("udpxy status"), || {
                    "no status table".to_owned()
                })
            }),
        ),
        None => println!("SKIP  browser (no Chrome/Chromium)"),
    }

    c.check("status lists no leftover clients", {
        std::thread::sleep(Duration::from_secs(7));
        util::get(PORT, "/status/", "", 1 << 20, t).and_then(|r| {
            ensure(
                String::from_utf8_lossy(&r.body).contains("No active clients."),
                || "clients still listed".to_owned(),
            )
        })
    });
    c.result("client matrix")
}

/// Record with VLC for a few seconds (as `nobody` when running as root: VLC
/// refuses to run as root).
fn vlc(url: &str, dst: &str) -> Result<(), String> {
    let mut cmd = if rustix::process::geteuid().is_root() {
        let mut c = Command::new("runuser");
        c.args(["-u", "nobody", "--", "cvlc"]);
        c
    } else {
        Command::new("cvlc")
    };
    cmd.args(["-q", "--intf", "dummy", "--run-time=6"])
        .args(["--http-user-agent", "VLC/3.0.21 LibVLC/3.0.21", url])
        .arg(format!("--sout=#std{{access=file,mux=ts,dst={dst}}}"))
        .arg("vlc://quit")
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let _ = cmd.status().map_err(|e| format!("cvlc: {e}"))?;
    Ok(())
}

pub fn matrix(image: Option<&str>) -> Result<(), String> {
    let work = std::env::temp_dir().join(format!("udpxy-clients-{}", std::process::id()));
    std::fs::create_dir_all(&work).map_err(|e| e.to_string())?;
    // VLC runs as nobody when started by root
    let _ = std::fs::set_permissions(&work, std::os::unix::fs::PermissionsExt::from_mode(0o777));
    let mut g = Guard {
        children: Vec::new(),
        container: false,
        work,
    };
    run_matrix(image, &mut g)
}
