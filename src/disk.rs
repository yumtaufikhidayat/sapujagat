use std::path::Path;
use std::process::{Command, Stdio};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Disk {
    pub total: u64,
    pub free: u64,
}

impl Disk {
    pub fn used(self) -> u64 {
        self.total.saturating_sub(self.free)
    }
}

pub fn parse_df(text: &str) -> Option<Disk> {
    let line = text.lines().skip(1).find(|l| !l.trim().is_empty())?;
    let cols: Vec<&str> = line.split_whitespace().collect();
    if cols.len() < 6 {
        return None;
    }
    for win in cols[1..cols.len() - 1].windows(4) {
        let Some(pct) = win[3].strip_suffix('%') else {
            continue;
        };
        if pct.is_empty() || !pct.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let Ok(total_kb) = win[0].parse::<u64>() else {
            continue;
        };
        if win[1].parse::<u64>().is_err() {
            continue;
        }
        let Ok(free_kb) = win[2].parse::<u64>() else {
            continue;
        };
        if total_kb == 0 {
            return None;
        }
        return Some(Disk {
            total: total_kb.checked_mul(1024)?,
            free: free_kb.checked_mul(1024)?,
        });
    }
    None
}

pub fn read(home: &Path) -> Option<Disk> {
    let out = Command::new("df")
        .arg("-Pk")
        .arg(home)
        .stdin(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    parse_df(&String::from_utf8_lossy(&out.stdout))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_df_macos_sample() {
        let out = "\
Filesystem   1024-blocks      Used Available Capacity  Mounted on
/dev/disk3s5   482797652 291234560 154321092    66%    /System/Volumes/Data
";
        assert_eq!(
            parse_df(out),
            Some(Disk {
                total: 482_797_652 * 1024,
                free: 154_321_092 * 1024,
            })
        );
    }

    #[test]
    fn parse_df_linux_sample() {
        let out = "\
Filesystem     1024-blocks      Used Available Capacity Mounted on
/dev/nvme0n1p2   245089280 120000000 112589280      52% /home
";
        assert_eq!(
            parse_df(out),
            Some(Disk {
                total: 245_089_280 * 1024,
                free: 112_589_280 * 1024,
            })
        );
    }

    #[test]
    fn parse_df_filesystem_names_with_spaces() {
        let auto_home = "\
Filesystem    1024-blocks      Used Available Capacity  Mounted on
map auto_home   104857600  41943040  62914560    40%    /System/Volumes/Data/home
";
        assert_eq!(
            parse_df(auto_home),
            Some(Disk {
                total: 104_857_600 * 1024,
                free: 62_914_560 * 1024,
            })
        );

        let smb = "\
Filesystem     1024-blocks      Used Available Capacity Mounted on
//u@h/My Share   524288000 209715200 314572800      40% /Volumes/My Share
";
        assert_eq!(
            parse_df(smb),
            Some(Disk {
                total: 524_288_000 * 1024,
                free: 314_572_800 * 1024,
            })
        );
    }

    #[test]
    fn parse_df_mount_points_with_spaces() {
        let out = "\
Filesystem   1024-blocks      Used Available Capacity  Mounted on
/dev/disk4s1   976762584 400000000 576762584    41%    /Volumes/Macintosh HD/User Data
";
        assert_eq!(
            parse_df(out),
            Some(Disk {
                total: 976_762_584 * 1024,
                free: 576_762_584 * 1024,
            })
        );
    }

    #[test]
    fn parse_df_long_device_names() {
        let out = "\
Filesystem                                                  1024-blocks      Used Available Capacity Mounted on
/dev/mapper/ubuntu--vg--very--long--logical--volume--root--01 1048576000 629145600 366000000      64% /home/pengguna
";
        assert_eq!(
            parse_df(out),
            Some(Disk {
                total: 1_048_576_000 * 1024,
                free: 366_000_000 * 1024,
            })
        );
    }

    #[test]
    fn parse_df_rejects_garbage_empty_and_zero_total() {
        assert_eq!(parse_df(""), None);
        assert_eq!(parse_df("   \n\t\n"), None);
        assert_eq!(
            parse_df("Filesystem 1024-blocks Used Available Capacity Mounted on\n"),
            None
        );
        assert_eq!(parse_df("df: /tidak/ada: No such file or directory\n"), None);
        assert_eq!(parse_df("bukan keluaran df sama sekali\n123 456\n"), None);
        assert_eq!(
            parse_df(
                "\
Filesystem 1024-blocks Used Available Capacity Mounted on
/dev/sda1  abc         def  ghi       50%      /
"
            ),
            None
        );
        assert_eq!(
            parse_df(
                "\
Filesystem   1024-blocks Used Available Capacity Mounted on
devfs                  0    0         0     100% /dev
"
            ),
            None
        );
        assert_eq!(
            parse_df(
                "\
Filesystem    1024-blocks Used Available Capacity Mounted on
map auto_home           0    0         0     100% /home
"
            ),
            None
        );
    }
}
