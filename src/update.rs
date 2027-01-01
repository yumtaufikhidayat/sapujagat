use std::process::{Command, Stdio};
use std::sync::mpsc::{channel, Receiver};
use std::thread;

const RELEASE_URL: &str = "https://github.com/yumtaufikhidayat/sapujagat/releases/latest";
const TAG_PREFIX: &str = "https://github.com/yumtaufikhidayat/sapujagat/releases/tag/v";
const CURL_ARGS: [&str; 14] = [
    "-q",
    "-s",
    "-I",
    "--max-time",
    "5",
    "--proto",
    "=https",
    "-A",
    "sapujagat",
    "-o",
    "/dev/null",
    "-w",
    "%{redirect_url}",
    RELEASE_URL,
];

fn parse_digits(part: &str) -> Option<u64> {
    if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    part.parse().ok()
}

fn parse_version(s: &str) -> Option<(u64, u64, u64)> {
    let mut parts = s.split('.');
    let major = parse_digits(parts.next()?)?;
    let minor = parse_digits(parts.next()?)?;
    let patch = parse_digits(parts.next()?)?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

pub fn newer_version(redirect_url: &str, current: &str) -> Option<String> {
    let trimmed = redirect_url.trim_end_matches([' ', '\t', '\r', '\n']);
    let version = trimmed.strip_prefix(TAG_PREFIX)?;
    let remote = parse_version(version)?;
    let local = parse_version(current)?;
    (remote > local).then(|| version.to_string())
}

fn check(command: &str, current: &str) -> Option<String> {
    let output = Command::new(command)
        .args(CURL_ARGS)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?
        .wait_with_output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let url = String::from_utf8(output.stdout).ok()?;
    newer_version(&url, current)
}

pub fn spawn(command: &str, current: &'static str) -> Receiver<Option<String>> {
    let (tx, rx) = channel();
    let command = command.to_string();
    thread::spawn(move || {
        let _ = tx.send(check(&command, current));
    });
    rx
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::TryRecvError;
    use std::time::{Duration, Instant};

    #[test]
    fn newer_version_accepts_strictly_higher_semver_and_trailing_whitespace() {
        let base = "https://github.com/yumtaufikhidayat/sapujagat/releases/tag/v";
        assert_eq!(newer_version(&format!("{base}0.1.3"), "0.1.2"), Some("0.1.3".into()));
        assert_eq!(
            newer_version(&format!("{base}0.1.10\r\n"), "0.1.2"),
            Some("0.1.10".into())
        );
        assert_eq!(
            newer_version(&format!("{base}0.2.0  \n"), "0.1.9"),
            Some("0.2.0".into())
        );
        assert_eq!(
            newer_version(&format!("{base}1.0.0\t "), "0.99.99"),
            Some("1.0.0".into())
        );
    }

    #[test]
    fn newer_version_rejects_older_equal_and_malformed_or_malicious_urls() {
        let base = "https://github.com/yumtaufikhidayat/sapujagat/releases/tag/v";
        let cases = [
            // Equal and older.
            (format!("{base}0.1.2"), "0.1.2"),
            (format!("{base}0.1.1"), "0.1.2"),
            (format!("{base}0.0.9"), "0.1.2"),
            (format!("{base}0.1.2"), "0.1.10"),
            // Other repo, owner, host, or scheme.
            (
                "https://github.com/otheruser/sapujagat/releases/tag/v9.9.9".into(),
                "0.1.2",
            ),
            (
                "https://github.com/yumtaufikhidayat/otherrepo/releases/tag/v9.9.9".into(),
                "0.1.2",
            ),
            (
                "http://github.com/yumtaufikhidayat/sapujagat/releases/tag/v9.9.9".into(),
                "0.1.2",
            ),
            (format!("https://evil.example/{base}9.9.9"), "0.1.2"),
            // Extra suffix, query, fragment, wrong part count, missing v, leading space.
            (format!("{base}0.1.3-rc1"), "0.1.2"),
            (format!("{base}0.1.3+build"), "0.1.2"),
            (format!("{base}0.1.3/extra"), "0.1.2"),
            (format!("{base}0.1.3?foo=bar"), "0.1.2"),
            (format!("{base}0.1.3#frag"), "0.1.2"),
            (format!("{base}0.1.3.4"), "0.1.2"),
            (format!("{base}0.1"), "0.1.2"),
            (
                "https://github.com/yumtaufikhidayat/sapujagat/releases/tag/0.1.3".into(),
                "0.1.2",
            ),
            (format!("{base}0.1.3 extra"), "0.1.2"),
            (format!(" {base}0.1.3"), "0.1.2"),
            // Control characters and terminal escape sequences.
            (format!("{base}0.1.3\x1b[31m"), "0.1.2"),
            (format!("{base}0.1.\x1b[2J3"), "0.1.2"),
            (format!("{base}0.1.3\x07"), "0.1.2"),
            (format!("{base}0.1.3\x00"), "0.1.2"),
            (format!("{base}0.1.3\nhttps://evil.example"), "0.1.2"),
            // Non-ASCII digits, empty input, invalid current.
            (format!("{base}0.1.\u{0663}"), "0.1.2"),
            (String::new(), "0.1.2"),
            (format!("{base}0.1.3"), "not-a-version"),
        ];
        for (url, current) in cases {
            assert_eq!(
                newer_version(&url, current),
                None,
                "url={url:?} current={current:?} must be rejected"
            );
        }
    }

    #[cfg(unix)]
    fn temp_dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("sapujagat-update-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.canonicalize().unwrap()
    }

    #[cfg(unix)]
    fn fake_curl(
        bin_dir: &std::path::Path,
        out_dir: &std::path::Path,
        exit_code: i32,
        stdout: &str,
        stderr: &str,
        delay_secs: Option<&str>,
    ) -> String {
        std::fs::create_dir_all(bin_dir).unwrap();
        std::fs::create_dir_all(out_dir).unwrap();
        let script = bin_dir.join("fake-curl.sh");
        let esc = |s: &str| s.replace('\'', "'\\''");
        let sleep_line = delay_secs.map_or_else(String::new, |s| format!("sleep {s}\n"));
        let body = format!(
            "#!/bin/sh\n\
             OUT='{out}'\n\
             i=0\n\
             for a in \"$@\"; do\n\
               printf '%s' \"$a\" > \"$OUT/arg.$i\"\n\
               i=$((i + 1))\n\
             done\n\
             printf '%s' \"$i\" > \"$OUT/argc\"\n\
             printf '1\\n' >> \"$OUT/invocations\"\n\
             {sleep_line}\
             printf '%s' '{stdout}'\n\
             printf '%s' '{stderr}' >&2\n\
             exit {exit_code}\n",
            out = esc(&out_dir.display().to_string()),
            stdout = esc(stdout),
            stderr = esc(stderr),
        );
        crate::ai::write_test_script(&script, &body);
        script.display().to_string()
    }

    #[cfg(unix)]
    fn read_args(out_dir: &std::path::Path) -> Vec<String> {
        let argc: usize = std::fs::read_to_string(out_dir.join("argc"))
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        (0..argc)
            .map(|i| std::fs::read_to_string(out_dir.join(format!("arg.{i}"))).unwrap())
            .collect()
    }

    #[cfg(unix)]
    #[test]
    fn spawn_invokes_curl_with_exact_args_and_returns_newer_version() {
        let base = temp_dir("exact-args");
        let out = base.join("out");
        let cmd = fake_curl(
            &base.join("bin"),
            &out,
            0,
            "https://github.com/yumtaufikhidayat/sapujagat/releases/tag/v0.2.0\n",
            "stderr noise must be ignored\n",
            None,
        );

        let rx = spawn(&cmd, "0.1.2");
        let got = rx.recv_timeout(Duration::from_secs(5)).expect("update check timed out");
        assert_eq!(got, Some("0.2.0".into()));

        let args = read_args(&out);
        assert_eq!(
            args,
            vec![
                "-q",
                "-s",
                "-I",
                "--max-time",
                "5",
                "--proto",
                "=https",
                "-A",
                "sapujagat",
                "-o",
                "/dev/null",
                "-w",
                "%{redirect_url}",
                "https://github.com/yumtaufikhidayat/sapujagat/releases/latest",
            ]
        );
        assert!(
            !args.iter().any(|a| a == "-L"),
            "curl must not follow redirects with -L"
        );
    }

    #[cfg(unix)]
    #[test]
    fn spawn_handles_offline_nonzero_garbage_and_missing_command_silently() {
        let base = temp_dir("failures");

        let out_offline = base.join("out-offline");
        let cmd_offline = fake_curl(
            &base.join("bin-offline"),
            &out_offline,
            6,
            "https://github.com/yumtaufikhidayat/sapujagat/releases/tag/v0.9.0\n",
            "Could not resolve host\n",
            None,
        );
        let got_offline = spawn(&cmd_offline, "0.1.2")
            .recv_timeout(Duration::from_secs(5))
            .expect("offline check timed out");
        assert_eq!(got_offline, None);
        assert!(
            out_offline.join("invocations").exists(),
            "offline fake curl must have been executed"
        );

        let out_garbage = base.join("out-garbage");
        let cmd_garbage = fake_curl(
            &base.join("bin-garbage"),
            &out_garbage,
            0,
            "\x1b[31mnot a valid url\n",
            "",
            None,
        );
        let got_garbage = spawn(&cmd_garbage, "0.1.2")
            .recv_timeout(Duration::from_secs(5))
            .expect("garbage check timed out");
        assert_eq!(got_garbage, None);
        assert!(
            out_garbage.join("invocations").exists(),
            "garbage fake curl must have been executed"
        );

        let got_missing = spawn("/nonexistent/sapujagat-no-curl", "0.1.2")
            .recv_timeout(Duration::from_secs(5))
            .expect("missing command check timed out");
        assert_eq!(got_missing, None);
    }

    #[cfg(unix)]
    #[test]
    fn spawn_runs_in_background_and_slow_command_does_not_block() {
        let base = temp_dir("slow");
        let out = base.join("out");
        let cmd = fake_curl(
            &base.join("bin"),
            &out,
            0,
            "https://github.com/yumtaufikhidayat/sapujagat/releases/tag/v0.2.0\n",
            "",
            Some("0.5"),
        );

        let start = Instant::now();
        let rx = spawn(&cmd, "0.1.2");
        assert!(
            start.elapsed() < Duration::from_millis(200),
            "spawn must return immediately without waiting for slow curl"
        );
        assert_eq!(
            rx.try_recv(),
            Err(TryRecvError::Empty),
            "slow curl should still be running in the background"
        );
        let got = rx.recv_timeout(Duration::from_secs(5)).expect("slow check timed out");
        assert_eq!(got, Some("0.2.0".into()));
    }
}
