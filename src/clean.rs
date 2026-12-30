use crate::guard;
use crate::scan::{disk_usage, human, Item};
use crate::tree::tilde_path;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};

fn is_running(pattern: &str) -> bool {
    Command::new("pgrep")
        .args(["-f", pattern])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        // Kalau pgrep tidak bisa dijalankan, anggap masih jalan (lebih aman).
        .map_or(true, |s| s.success())
}

#[cfg(target_os = "macos")]
fn to_trash(path: &Path) -> Result<(), trash::Error> {
    use trash::macos::{DeleteMethod, TrashContextExtMacos};
    // NSFileManager tidak perlu izin mengontrol Finder.
    let mut ctx = trash::TrashContext::default();
    ctx.set_delete_method(DeleteMethod::NsFileManager);
    ctx.delete(path)
}

#[cfg(not(target_os = "macos"))]
fn to_trash(path: &Path) -> Result<(), trash::Error> {
    trash::delete(path)
}

/// Memeriksa apakah sebuah target boleh dipindahkan ke Trash.
pub fn check_target(home: &Path, item: &Item, target: &Path) -> Result<(), &'static str> {
    let custom = item.rule.category == "Custom";
    guard::check(home, target)?;
    let mut matched_top: Option<(PathBuf, usize, usize)> = None;
    for root in &item.roots {
        if let Ok(rel) = target.strip_prefix(root) {
            let mut comps = rel.components();
            if let Some(Component::Normal(first)) = comps.next() {
                let depth = 1 + comps.count();
                let root_len = root.components().count();
                if matched_top.as_ref().is_none_or(|(_, _, best_len)| root_len > *best_len) {
                    matched_top = Some((root.join(first), depth, root_len));
                }
            }
        }
    }
    let Some((top, depth, _)) = matched_top else {
        return Err("outside rule folder");
    };
    if depth > 1 {
        guard::check(home, &top)?;
        guard::check_contents(&top, custom)?;
    }
    guard::check_contents(target, custom)
}

const NOT_CHECKED: &str = "belongs to another unchecked finding";
const CHANGED: &str = "changed since confirmation";
const UNREADABLE: &str = "contents cannot be inspected";

/// Satu path di rencana: inilah yang tampil di konfirmasi dan satu-satunya yang boleh dipindah.
#[derive(Clone, Debug)]
pub struct Planned {
    pub path: PathBuf,
    pub skip: Option<&'static str>,
    pub bytes: u64,
    pub is_dir: bool,
    /// Sidik daftar isi saat konfirmasi dibuat.
    fingerprint: u64,
}

#[derive(Clone, Debug)]
pub struct PlanItem {
    pub item: Item,
    pub targets: Vec<Planned>,
}

/// Identitas file di disk. Dipakai supaya beda huruf besar kecil tidak meloloskan apa pun.
type Id = (u64, u64);

/// Identitas `path` lalu semua folder induknya.
fn chain(path: &Path) -> Vec<Id> {
    path.ancestors()
        .filter_map(|p| p.symlink_metadata().ok())
        .map(|m| (m.dev(), m.ino()))
        .collect()
}

/// Wilayah satu temuan: foldernya, dan path di dalamnya yang dicentang.
struct Owner {
    roots: Vec<Vec<Id>>,
    allowed: Vec<Id>,
    whole: bool,
}

fn owners(chosen: &[Item], all: &[Item]) -> Vec<Owner> {
    all.iter()
        .map(|item| {
            let picked = chosen
                .iter()
                .find(|c| c.rule.id == item.rule.id && item.rule.level.removable());
            Owner {
                roots: item
                    .roots
                    .iter()
                    .filter_map(|r| r.canonicalize().ok())
                    .map(|r| chain(&r))
                    .collect(),
                allowed: picked.map_or_else(Vec::new, |c| {
                    c.targets.iter().filter_map(|t| chain(t).first().copied()).collect()
                }),
                whole: picked.is_some_and(|c| item.targets.iter().all(|t| c.targets.contains(t))),
            }
        })
        .collect()
}

/// Sidik nama, jenis, dan identitas semua isi. Isi file tidak dibaca.
fn fingerprint(target: &Path) -> Option<u64> {
    let mut seen = Vec::new();
    let mut stack = vec![target.to_path_buf()];
    while let Some(path) = stack.pop() {
        let meta = path.symlink_metadata().ok()?;
        if meta.is_dir() {
            for entry in std::fs::read_dir(&path).ok()? {
                stack.push(entry.ok()?.path());
            }
        }
        seen.push((
            path,
            meta.dev(),
            meta.ino(),
            meta.file_type().is_dir(),
            meta.file_type().is_symlink(),
        ));
    }
    seen.sort();
    let mut hasher = DefaultHasher::new();
    seen.hash(&mut hasher);
    Some(hasher.finish())
}

fn planned(home: &Path, item: &Item, path: &Path, skip: Option<&'static str>) -> Planned {
    // Sidik diambil lebih dulu: yang muncul sesudahnya membuat sidik tidak cocok saat eksekusi.
    let fingerprint = fingerprint(path);
    let skip = skip
        .or_else(|| check_target(home, item, path).err())
        .or_else(|| fingerprint.is_none().then_some(UNREADABLE));
    Planned {
        path: path.to_path_buf(),
        skip,
        bytes: disk_usage(path, &mut false),
        is_dir: path.symlink_metadata().is_ok_and(|m| m.is_dir()),
        fingerprint: fingerprint.unwrap_or_default(),
    }
}

/// Yang tidak dicentang menang: folder yang memuat wilayah temuan lain dipecah, sisanya saja yang ikut.
fn resolve(home: &Path, item: &Item, path: &Path, owners: &[Owner], out: &mut Vec<Planned>) {
    let entry = planned(home, item, path, None);
    if entry.skip.is_some() {
        out.push(entry);
        return;
    }
    let ids = chain(path);
    let Some(me) = ids.first() else {
        out.push(planned(home, item, path, Some(UNREADABLE)));
        return;
    };
    let holds_unchecked_folder = owners
        .iter()
        .any(|o| !o.whole && o.roots.iter().any(|r| r.contains(me)));
    if holds_unchecked_folder {
        let children = std::fs::read_dir(path).and_then(|rd| rd.map(|e| e.map(|e| e.path())).collect());
        let Ok::<Vec<PathBuf>, std::io::Error>(mut children) = children else {
            out.push(planned(home, item, path, Some(NOT_CHECKED)));
            return;
        };
        children.sort();
        for child in children {
            resolve(home, item, &child, owners, out);
        }
        return;
    }
    // Pemilik = temuan dengan folder paling dalam yang memuat path ini. Semuanya harus mencentang.
    let inside = |root: &Vec<Id>| root.first().is_some_and(|id| ids[1..].contains(id));
    let deepest = owners
        .iter()
        .flat_map(|o| &o.roots)
        .filter(|r| inside(r))
        .map(Vec::len)
        .max();
    let blocked = owners.iter().any(|o| {
        o.roots.iter().any(|r| inside(r) && Some(r.len()) == deepest) && !o.allowed.iter().any(|a| ids.contains(a))
    });
    if blocked {
        out.push(planned(home, item, path, Some(NOT_CHECKED)));
    } else {
        out.push(entry);
    }
}

/// `chosen` berisi temuan terpilih (targets = path tercentang), `all` semua temuan.
pub fn plan(home: &Path, chosen: &[Item], all: &[Item]) -> Vec<PlanItem> {
    let owners = owners(chosen, all);
    let mut plan: Vec<PlanItem> = chosen
        .iter()
        .map(|item| {
            let mut targets = Vec::new();
            if item.rule.level.removable() {
                for path in &item.targets {
                    resolve(home, item, path, &owners, &mut targets);
                }
            }
            PlanItem {
                item: item.clone(),
                targets,
            }
        })
        .collect();
    // Aturan yang tumpang tindih tidak boleh memindah path yang sama dua kali.
    let accepted: Vec<Vec<Id>> = plan
        .iter()
        .flat_map(|p| &p.targets)
        .map(|t| if t.skip.is_none() { chain(&t.path) } else { Vec::new() })
        .collect();
    let mut index = 0;
    for part in &mut plan {
        part.targets.retain(|_| {
            let mine = &accepted[index];
            let covered = accepted.iter().enumerate().any(|(other, theirs)| {
                theirs.first().is_some_and(|id| {
                    other != index && mine.contains(id) && (mine.first() != Some(id) || other < index)
                })
            });
            index += 1;
            !covered
        });
    }
    plan
}

/// Hasil eksekusi, apa adanya.
#[derive(Clone, Debug, Default)]
pub struct Outcome {
    pub dry_run: bool,
    pub moved: usize,
    pub bytes: u64,
    /// (path atau nama temuan, alasan) untuk semua yang dilewati atau gagal.
    pub problems: Vec<(String, String)>,
    /// Laporan per temuan (dibaca uji).
    #[cfg_attr(not(test), allow(dead_code))]
    pub lines: Vec<String>,
}

/// Menjalankan rencana persis. Pemeriksaan ulang hanya bisa menambah penolakan, tidak menambah target.
/// Mengembalikan laporan per item.
pub fn execute_outcome(
    home: &Path,
    plan: &[PlanItem],
    dry_run: bool,
    mut mover: impl FnMut(&Path) -> Result<(), String>,
) -> Outcome {
    let mut problems: Vec<(String, String)> = Vec::new();
    let mut report = Vec::new();
    let (mut total_ok, mut total_moved) = (0usize, 0u64);
    for PlanItem { item, targets } in plan {
        let name = &item.rule.name;
        if !item.rule.level.removable() {
            report.push(format!("{name}: skipped, level {}", item.rule.level.label()));
            problems.push((name.clone(), format!("level {}", item.rule.level.label())));
            continue;
        }
        if item.rule.busy.is_some_and(is_running) {
            report.push(format!("{name}: skipped, app is still running"));
            problems.push((name.clone(), "app is still running".into()));
            continue;
        }
        let (mut ok, mut moved_bytes, mut skipped) = (0usize, 0u64, Vec::new());
        for target in targets {
            if let Some(why) = target.skip {
                skipped.push(why.to_string());
                problems.push((tilde_path(home, &target.path), why.to_string()));
                continue;
            }
            // Periksa ulang tepat sebelum memindah. Sidik isi diambil paling akhir supaya celahnya sempit.
            let unchanged = check_target(home, item, &target.path).and_then(|()| {
                (fingerprint(&target.path) == Some(target.fingerprint))
                    .then_some(())
                    .ok_or(CHANGED)
            });
            let result = match unchanged {
                Err(why) => Err(why.to_string()),
                Ok(()) if dry_run => Ok(()),
                Ok(()) => mover(&target.path),
            };
            match result {
                Ok(()) => {
                    ok += 1;
                    moved_bytes += target.bytes;
                }
                Err(e) => {
                    problems.push((tilde_path(home, &target.path), e.clone()));
                    skipped.push(e);
                }
            }
        }
        total_ok += ok;
        total_moved += moved_bytes;
        let verb = if dry_run { "would move" } else { "moved" };
        let noun = if ok == 1 { "item" } else { "items" };
        let mut line = format!("{name}: {ok} {noun} {verb} to Trash ({})", human(moved_bytes));
        if let Some(first) = skipped.first() {
            line.push_str(&format!(", {} skipped ({first})", skipped.len()));
        }
        report.push(line);
    }
    if !dry_run && total_ok > 0 {
        report.push(format!(
            "Total {} moved to Trash. Disk space is freed only after Trash is emptied.",
            human(total_moved)
        ));
    }
    Outcome {
        dry_run,
        moved: total_ok,
        bytes: total_moved,
        problems,
        lines: report,
    }
}

#[cfg(test)]
pub fn execute(
    home: &Path,
    plan: &[PlanItem],
    dry_run: bool,
    mover: impl FnMut(&Path) -> Result<(), String>,
) -> Vec<String> {
    execute_outcome(home, plan, dry_run, mover).lines
}

/// Menjalankan rencana dengan Trash asli.
pub fn run_plan(home: &Path, plan: &[PlanItem], dry_run: bool) -> Outcome {
    execute_outcome(home, plan, dry_run, |p| to_trash(p).map_err(|e| e.to_string()))
}

#[cfg(test)]
pub fn run(home: &Path, items: &[&Item], dry_run: bool) -> Vec<String> {
    run_with(home, items, dry_run, |p| to_trash(p).map_err(|e| e.to_string()))
}

#[cfg(test)]
pub(crate) fn run_with(
    home: &Path,
    items: &[&Item],
    dry_run: bool,
    mover: impl FnMut(&Path) -> Result<(), String>,
) -> Vec<String> {
    let owned: Vec<Item> = items.iter().map(|i| (*i).clone()).collect();
    execute(home, &plan(home, &owned, &owned), dry_run, mover)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rules::{Level, Rule};
    use crate::scan;
    use std::fs;
    use std::path::PathBuf;

    fn home(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("sapujagat-clean-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir.canonicalize().unwrap()
    }

    fn make(home: &Path, rel: &str, size: usize) {
        let p = home.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, vec![1u8; size]).unwrap();
    }

    fn rule(category: &str, path: &str) -> Rule {
        Rule {
            id: "uji".into(),
            category: category.into(),
            name: "Cache Uji".into(),
            path: path.into(),
            level: Level::Aman,
            note: String::new(),
            busy: None,
        }
    }

    #[test]
    fn builtin_skips_nested_jks_and_moves_clean_sibling() {
        let h = home("builtin-jks");
        make(&h, "Library/Caches/Homebrew/berisi-jks/sub/sub2/release.jks", 1);
        make(&h, "Library/Caches/Homebrew/bersih/cache.tar.gz", 1);
        let item = scan::scan_rule(&h, rule("Packages", "Library/Caches/Homebrew")).unwrap();

        let mut moved = Vec::new();
        let report = run_with(&h, &[&item], false, |p| {
            moved.push(p.to_path_buf());
            Ok(())
        });

        let clean = h.join("Library/Caches/Homebrew/bersih");
        let bad = h.join("Library/Caches/Homebrew/berisi-jks");
        assert_eq!(moved, vec![clean]);
        assert!(!moved.contains(&bad));
        assert!(report[0].contains("1 item moved"), "laporan: {}", report[0]);
        assert!(report[0].contains("1 skipped"), "laporan: {}", report[0]);
        assert!(
            report[0].to_lowercase().contains("keystore"),
            "laporan harus menyebut keystore: {}",
            report[0]
        );
    }

    #[test]
    fn builtin_dry_run_skips_nested_uppercase_keystore() {
        let h = home("builtin-keystore-dry");
        make(&h, "Library/Caches/Homebrew/berisi-ks/sub/sub2/debug.KEYSTORE", 1);
        make(&h, "Library/Caches/Homebrew/bersih/cache.tar.gz", 1);
        let item = scan::scan_rule(&h, rule("Packages", "Library/Caches/Homebrew")).unwrap();

        let mut moved = Vec::new();
        let report = run_with(&h, &[&item], true, |p| {
            moved.push(p.to_path_buf());
            Ok(())
        });

        assert!(moved.is_empty(), "dry_run tidak boleh memanggil mover");
        assert!(report[0].contains("1 item would move"), "laporan: {}", report[0]);
        assert!(report[0].contains("1 skipped"), "laporan: {}", report[0]);
        assert!(
            report[0].to_lowercase().contains("keystore"),
            "laporan harus menyebut keystore: {}",
            report[0]
        );
    }

    #[test]
    fn custom_rule_refuses_nested_keystore_and_git() {
        let h = home("custom-precious");
        make(&h, "Library/Caches/Homebrew/ada-jks/sub/release.jks", 1);
        make(&h, "Library/Caches/Homebrew/ada-git/sub/.git/config", 1);
        make(&h, "Library/Caches/Homebrew/bersih/file.tmp", 1);
        let item = scan::scan_rule(&h, rule("Custom", "Library/Caches/Homebrew")).unwrap();

        let mut moved = Vec::new();
        let report = run_with(&h, &[&item], false, |p| {
            moved.push(p.to_path_buf());
            Ok(())
        });

        let clean = h.join("Library/Caches/Homebrew/bersih");
        assert_eq!(moved, vec![clean]);
        assert!(report[0].contains("1 item moved"), "laporan: {}", report[0]);
        assert!(report[0].contains("2 skipped"), "laporan: {}", report[0]);
    }

    #[test]
    fn builtin_still_moves_entry_with_nested_git() {
        let h = home("builtin-git");
        make(&h, "Library/Caches/Homebrew/repo-cache/sub/.git/config", 1);
        let item = scan::scan_rule(&h, rule("Packages", "Library/Caches/Homebrew")).unwrap();

        let mut moved = Vec::new();
        let report = run_with(&h, &[&item], false, |p| {
            moved.push(p.to_path_buf());
            Ok(())
        });

        let entry = h.join("Library/Caches/Homebrew/repo-cache");
        assert_eq!(moved, vec![entry]);
        assert!(report[0].contains("1 item moved"), "laporan: {}", report[0]);
        assert!(!report[0].contains("skipped"), "laporan: {}", report[0]);
    }

    #[test]
    fn reported_size_counts_only_moved_and_dry_run_entries() {
        let h = home("size-skipped");
        let r = rule("Packages", "Library/Caches/Homebrew");
        make(&h, "Library/Caches/Homebrew/bersih/kecil.bin", 10 * 1024);
        let clean_bytes = scan::scan_rule(&h, r.clone()).unwrap().bytes;

        make(&h, "Library/Caches/Homebrew/berisi-jks/besar.bin", 2 * 1024 * 1024);
        make(&h, "Library/Caches/Homebrew/berisi-jks/sub/release.jks", 1);
        let item = scan::scan_rule(&h, r).unwrap();
        assert!(scan::human(item.bytes).contains("MB"));

        let expected = format!("({})", scan::human(clean_bytes));

        let mut moved = Vec::new();
        let report = run_with(&h, &[&item], false, |p| {
            moved.push(p.to_path_buf());
            Ok(())
        });
        assert_eq!(moved, vec![h.join("Library/Caches/Homebrew/bersih")]);
        assert!(
            report[0].contains(expected.as_str()),
            "ukuran harus {expected}, dapat: {}",
            report[0]
        );
        assert!(
            !report[0].contains("MB"),
            "ukuran dilewati ikut terhitung: {}",
            report[0]
        );

        let mut moved_dry = Vec::new();
        let report_dry = run_with(&h, &[&item], true, |p| {
            moved_dry.push(p.to_path_buf());
            Ok(())
        });
        assert!(moved_dry.is_empty());
        assert!(
            report_dry[0].contains(expected.as_str()),
            "ukuran dry-run harus {expected}, dapat: {}",
            report_dry[0]
        );
        assert!(
            !report_dry[0].contains("MB"),
            "ukuran dilewati ikut terhitung saat dry-run: {}",
            report_dry[0]
        );
    }

    #[test]
    fn reported_size_excludes_entry_when_mover_fails() {
        let h = home("size-mover-err");
        let r = rule("Packages", "Library/Caches/Homebrew");
        make(&h, "Library/Caches/Homebrew/berhasil/kecil.bin", 10 * 1024);
        let ok_bytes = scan::scan_rule(&h, r.clone()).unwrap().bytes;

        make(&h, "Library/Caches/Homebrew/gagal/besar.bin", 2 * 1024 * 1024);
        let item = scan::scan_rule(&h, r).unwrap();
        assert!(scan::human(item.bytes).contains("MB"));

        let fail_target = h.join("Library/Caches/Homebrew/gagal");
        let mut moved = Vec::new();
        let report = run_with(&h, &[&item], false, |p| {
            if p == fail_target.as_path() {
                Err("permission denied".into())
            } else {
                moved.push(p.to_path_buf());
                Ok(())
            }
        });

        let expected = format!("({})", scan::human(ok_bytes));
        assert_eq!(moved, vec![h.join("Library/Caches/Homebrew/berhasil")]);
        assert!(report[0].contains("1 item moved"), "laporan: {}", report[0]);
        assert!(
            report[0].contains("1 skipped (permission denied)"),
            "laporan: {}",
            report[0]
        );
        assert!(
            report[0].contains(expected.as_str()),
            "ukuran harus {expected}, dapat: {}",
            report[0]
        );
        assert!(
            !report[0].contains("MB"),
            "ukuran entri yang gagal dipindah ikut terhitung: {}",
            report[0]
        );
    }

    fn claims_moved_or_trash_emptying(line: &str) -> bool {
        let lower = line.to_lowercase();
        let says_nothing = lower.contains("nothing");
        (!says_nothing && lower.contains("moved to trash"))
            || lower.contains("trash is emptied")
            || lower.contains("empty trash")
            || lower.contains("disk space")
    }

    #[test]
    fn real_run_report_summarizes_total_moved_across_rules_and_dry_run_makes_no_moved_claim() {
        let h = home("summary-total");
        let mut r1 = rule("Packages", "Library/Caches/RuleSatu");
        r1.id = "uji-1".into();
        r1.name = "Cache Satu".into();
        let mut r2 = rule("Packages", "Library/Caches/RuleDua");
        r2.id = "uji-2".into();
        r2.name = "Cache Dua".into();

        make(&h, "Library/Caches/RuleSatu/a/data.bin", 600 * 1024);
        make(&h, "Library/Caches/RuleDua/b/data.bin", 700 * 1024);
        let item1 = scan::scan_rule(&h, r1).unwrap();
        let ok2_bytes = scan::scan_rule(&h, r2.clone()).unwrap().bytes;

        // Tambahkan entri ber-keystore agar ringkasan hanya menjumlahkan yang benar-benar dipindah.
        make(&h, "Library/Caches/RuleDua/berisi-jks/besar.bin", 3 * 1024 * 1024);
        make(&h, "Library/Caches/RuleDua/berisi-jks/sub/release.jks", 1);
        let item2 = scan::scan_rule(&h, r2).unwrap();

        let total_moved = item1.bytes + ok2_bytes;
        let total_human = scan::human(total_moved);
        assert_ne!(total_human, scan::human(item1.bytes));
        assert_ne!(total_human, scan::human(ok2_bytes));
        assert!(
            total_human.contains("MB"),
            "total lintas aturan harus dalam MB agar berbeda dari tiap aturan: {total_human}"
        );

        let mut moved = Vec::new();
        let report = run_with(&h, &[&item1, &item2], false, |p| {
            moved.push(p.to_path_buf());
            Ok(())
        });
        assert_eq!(moved.len(), 2);

        let summary = report
            .iter()
            .skip(2)
            .find(|line| {
                line.contains(total_human.as_str())
                    && line.contains("moved to Trash")
                    && line.contains("Trash is emptied")
            })
            .unwrap_or_else(|| {
                panic!(
                    "laporan real run harus punya baris ringkasan dengan total '{total_human}', 'moved to Trash', dan 'Trash is emptied':\n{}",
                    report.join("\n")
                )
            });
        assert!(
            !summary.contains("would move"),
            "ringkasan real run tidak boleh memakai 'would move': {summary}"
        );

        let mut moved_dry = Vec::new();
        let dry_report = run_with(&h, &[&item1, &item2], true, |p| {
            moved_dry.push(p.to_path_buf());
            Ok(())
        });
        assert!(moved_dry.is_empty(), "dry_run tidak boleh memanggil mover");
        for line in &dry_report {
            let without_planned = line.replace("would move to Trash", "");
            assert!(
                !without_planned.contains("moved to Trash"),
                "laporan dry-run tidak boleh mengklaim data sudah dipindah ke Trash:\n{}",
                dry_report.join("\n")
            );
            assert!(
                !line.contains("Trash is emptied") && !line.contains("empty Trash"),
                "laporan dry-run tidak boleh menyebut Trash dikosongkan:\n{}",
                dry_report.join("\n")
            );
        }
        assert!(
            !dry_report.iter().skip(2).any(|l| l.contains(total_human.as_str())),
            "laporan dry-run tidak boleh menampilkan ringkasan total yang sudah dipindah:\n{}",
            dry_report.join("\n")
        );
    }

    #[test]
    fn real_run_report_does_not_claim_moved_when_nothing_was_moved() {
        let h = home("summary-nothing-moved");

        // 1. Daftar aturan kosong.
        let report_empty = run_with(&h, &[], false, |_| Ok(()));
        for line in &report_empty {
            assert!(
                !claims_moved_or_trash_emptying(line),
                "laporan kosong tidak boleh mengklaim ada data dipindah atau menunggu Trash dikosongkan:\n{}",
                report_empty.join("\n")
            );
        }

        // 2. Semua target dilewati oleh guard (keystore).
        make(&h, "Library/Caches/GuardSkip/rahasia/release.jks", 1024);
        let item_skip = scan::scan_rule(&h, rule("Packages", "Library/Caches/GuardSkip")).unwrap();
        let mut moved_skip = Vec::new();
        let report_skip = run_with(&h, &[&item_skip], false, |p| {
            moved_skip.push(p.to_path_buf());
            Ok(())
        });
        assert!(moved_skip.is_empty());
        for line in report_skip.iter().skip(1) {
            assert!(
                !claims_moved_or_trash_emptying(line),
                "saat semua target dilewati, tidak boleh ada ringkasan klaim pemindahan ke Trash:\n{}",
                report_skip.join("\n")
            );
        }

        // 3. Semua target gagal dipindah oleh mover.
        make(&h, "Library/Caches/MoverFail/entri/file.bin", 4096);
        let item_fail = scan::scan_rule(&h, rule("Packages", "Library/Caches/MoverFail")).unwrap();
        let report_fail = run_with(&h, &[&item_fail], false, |_| Err("permission denied".into()));
        for line in report_fail.iter().skip(1) {
            assert!(
                !claims_moved_or_trash_emptying(line),
                "saat semua mover gagal, tidak boleh ada ringkasan klaim pemindahan ke Trash:\n{}",
                report_fail.join("\n")
            );
        }

        // 4. Aturan tidak boleh dihapus (Level::Jangan).
        make(&h, "Library/Caches/JanganSkip/file.bin", 4096);
        let mut r_jangan = rule("System", "Library/Caches/JanganSkip");
        r_jangan.level = Level::Jangan;
        let item_jangan = scan::scan_rule(&h, r_jangan).unwrap();
        let report_jangan = run_with(&h, &[&item_jangan], false, |_| Ok(()));
        for line in &report_jangan {
            assert!(
                !claims_moved_or_trash_emptying(line),
                "saat hanya ada aturan KEEP, laporan tidak boleh mengklaim ada yang dipindah ke Trash:\n{}",
                report_jangan.join("\n")
            );
        }
    }

    #[test]
    fn deep_target_blocked_by_sibling_keystore_in_same_top_level_entry() {
        let h = home("deep-jks-sibling");
        make(&h, "Library/Caches/Homebrew/berisi-jks/deep/sub/ok.bin", 1024);
        make(&h, "Library/Caches/Homebrew/berisi-jks/other/release.jks", 1);
        make(&h, "Library/Caches/Homebrew/bersih/deep/sub/ok.bin", 1024);

        let mut item = scan::scan_rule(&h, rule("Packages", "Library/Caches/Homebrew")).unwrap();
        let bad_deep = h.join("Library/Caches/Homebrew/berisi-jks/deep/sub/ok.bin");
        let ok_deep = h.join("Library/Caches/Homebrew/bersih/deep/sub/ok.bin");
        item.targets = vec![bad_deep.clone(), ok_deep.clone()];

        let err = check_target(&h, &item, &bad_deep).unwrap_err();
        assert!(
            err.to_lowercase().contains("keystore"),
            "target dalam entri top-level ber-keystore harus ditolak: {err}"
        );
        assert!(check_target(&h, &item, &ok_deep).is_ok());

        let mut moved = Vec::new();
        let report = run_with(&h, &[&item], false, |p| {
            moved.push(p.to_path_buf());
            Ok(())
        });
        assert_eq!(moved, vec![ok_deep]);
        assert!(
            report[0].contains("1 item moved") && report[0].contains("1 skipped"),
            "laporan: {}",
            report[0]
        );
    }

    #[test]
    fn deep_target_custom_rule_blocked_by_sibling_git_while_builtin_allows() {
        let h = home("deep-git");
        make(&h, "Library/Caches/Homebrew/repo/sub/.git/config", 1);
        make(&h, "Library/Caches/Homebrew/repo/deep/cache.bin", 1024);
        make(&h, "Library/Caches/Homebrew/bersih/deep/ok.bin", 1024);

        let git_deep = h.join("Library/Caches/Homebrew/repo/deep/cache.bin");
        let ok_deep = h.join("Library/Caches/Homebrew/bersih/deep/ok.bin");

        let mut custom = scan::scan_rule(&h, rule("Custom", "Library/Caches/Homebrew")).unwrap();
        custom.targets = vec![git_deep.clone(), ok_deep.clone()];
        let err = check_target(&h, &custom, &git_deep).unwrap_err();
        assert!(
            err.to_lowercase().contains("git"),
            "aturan kustom harus menolak target dalam entri top-level ber-git: {err}"
        );
        let mut moved_custom = Vec::new();
        run_with(&h, &[&custom], false, |p| {
            moved_custom.push(p.to_path_buf());
            Ok(())
        });
        assert_eq!(moved_custom, vec![ok_deep.clone()]);

        let mut builtin = scan::scan_rule(&h, rule("Packages", "Library/Caches/Homebrew")).unwrap();
        builtin.targets = vec![git_deep.clone(), ok_deep.clone()];
        assert!(check_target(&h, &builtin, &git_deep).is_ok());
        let mut moved_builtin = Vec::new();
        run_with(&h, &[&builtin], false, |p| {
            moved_builtin.push(p.to_path_buf());
            Ok(())
        });
        assert_eq!(moved_builtin, vec![git_deep, ok_deep]);
    }

    #[test]
    fn deep_target_refuses_outside_roots_root_itself_symlink_and_unreadable_top() {
        let h = home("deep-bounds-sym-unreadable");
        make(&h, "Library/Caches/Homebrew/bersih/a.bin", 1024);
        make(&h, "Library/Caches/Other/luar.bin", 1024);

        let base = scan::scan_rule(&h, rule("Packages", "Library/Caches/Homebrew")).unwrap();
        let outside = h.join("Library/Caches/Other/luar.bin");
        let root = h.join("Library/Caches/Homebrew");
        assert!(
            check_target(&h, &base, &outside).is_err(),
            "target di luar item.roots harus ditolak"
        );
        assert!(
            check_target(&h, &base, &root).is_err(),
            "folder root sendiri tidak boleh menjadi target"
        );

        let mut refused = vec![outside, root];

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;

            make(&h, "Library/Caches/OutsideTarget/secret.bin", 1024);
            fs::create_dir_all(h.join("Library/Caches/Homebrew/top")).unwrap();
            std::os::unix::fs::symlink(
                h.join("Library/Caches/OutsideTarget"),
                h.join("Library/Caches/Homebrew/top/mid_link"),
            )
            .unwrap();
            let via_mid = h.join("Library/Caches/Homebrew/top/mid_link/secret.bin");
            assert!(
                check_target(&h, &base, &via_mid).is_err(),
                "symlink di tengah path target harus ditolak"
            );
            refused.push(via_mid);

            std::os::unix::fs::symlink(
                h.join("Library/Caches/OutsideTarget"),
                h.join("Library/Caches/Homebrew/top_link"),
            )
            .unwrap();
            let via_top = h.join("Library/Caches/Homebrew/top_link/secret.bin");
            assert!(
                check_target(&h, &base, &via_top).is_err(),
                "symlink pada entri top-level harus ditolak"
            );
            refused.push(via_top);

            make(&h, "Library/Caches/Homebrew/top_locked/deep/ok.bin", 1024);
            let locked_sib = h.join("Library/Caches/Homebrew/top_locked/locked_sib");
            fs::create_dir_all(&locked_sib).unwrap();
            fs::set_permissions(&locked_sib, fs::Permissions::from_mode(0o000)).unwrap();
            let unreadable = fs::read_dir(&locked_sib).is_err();
            let locked_deep = h.join("Library/Caches/Homebrew/top_locked/deep/ok.bin");
            let res = check_target(&h, &base, &locked_deep);
            let _ = fs::set_permissions(&locked_sib, fs::Permissions::from_mode(0o755));
            if unreadable {
                assert!(
                    res.is_err(),
                    "entri top-level dengan subfolder tidak terbaca harus menolak target di dalamnya"
                );
            }
        }

        let mut item_bad = base.clone();
        item_bad.targets = refused;
        let mut moved = Vec::new();
        run_with(&h, &[&item_bad], false, |p| {
            moved.push(p.to_path_buf());
            Ok(())
        });
        assert!(moved.is_empty(), "target ditolak tidak boleh dipindah: {moved:?}");

        let mut item_jangan = base;
        item_jangan.rule.level = Level::Jangan;
        item_jangan.targets = vec![h.join("Library/Caches/Homebrew/bersih/a.bin")];
        run_with(&h, &[&item_jangan], false, |p| {
            moved.push(p.to_path_buf());
            Ok(())
        });
        assert!(
            moved.is_empty(),
            "JANGAN pada kedalaman berapa pun tidak boleh dipindah: {moved:?}"
        );
    }

    fn entry(home: &Path, id: &str, category: &str, path: &str, level: Level) -> Item {
        let mut r = rule(category, path);
        (r.id, r.name, r.level) = (id.into(), id.into(), level);
        scan::scan_rule(home, r).unwrap()
    }

    fn moved_by(home: &Path, plan: &[PlanItem]) -> Vec<PathBuf> {
        let mut moved = Vec::new();
        execute(home, plan, false, |p| {
            moved.push(p.to_path_buf());
            Ok(())
        });
        moved.sort();
        moved
    }

    #[test]
    fn unchecked_finding_is_never_moved_through_an_overlapping_rule() {
        let h = home("overlap");
        make(&h, "Library/Caches/Homebrew/a.tar", 1);
        make(&h, "Library/Caches/lain/b.tar", 1);
        let brew = entry(&h, "brew", "Packages", "Library/Caches/Homebrew", Level::Aman);
        let custom = entry(&h, "custom", "Custom", "Library/Caches", Level::Cek);
        let all = [brew.clone(), custom.clone()];
        // Hanya aturan luas yang dicentang: folder milik brew tidak ikut, sisanya ikut.
        let plan = plan(&h, std::slice::from_ref(&custom), &all);
        assert_eq!(moved_by(&h, &plan), [h.join("Library/Caches/lain")]);
        assert!(plan[0]
            .targets
            .iter()
            .any(|t| t.skip.is_some() && t.path.starts_with(&brew.roots[0])));
        // Hanya temuan yang lebih spesifik yang dicentang: tetap bisa dipindah.
        let only_brew = super::plan(&h, std::slice::from_ref(&brew), &all);
        assert_eq!(moved_by(&h, &only_brew), [h.join("Library/Caches/Homebrew/a.tar")]);
        // Dua-duanya: tidak ada path ganda atau tumpang tindih.
        let both = super::plan(&h, &all, &all);
        assert_eq!(
            moved_by(&h, &both),
            [h.join("Library/Caches/Homebrew"), h.join("Library/Caches/lain")]
        );
    }

    #[test]
    fn identical_rules_need_both_checked_and_jangan_always_wins() {
        let h = home("same-root");
        make(&h, "Library/Caches/sama/a", 1);
        make(&h, "Library/Caches/besar/arsip/x", 1);
        make(&h, "Library/Caches/besar/biasa", 1);
        let a = entry(&h, "a", "Packages", "Library/Caches/sama", Level::Aman);
        let b = entry(&h, "b", "Custom", "Library/Caches/sama", Level::Cek);
        let all = [a.clone(), b];
        assert!(moved_by(&h, &plan(&h, std::slice::from_ref(&a), &all)).is_empty());
        let arsip = entry(&h, "arsip", "System", "Library/Caches/besar/arsip", Level::Jangan);
        let luas = entry(&h, "luas", "Custom", "Library/Caches/besar", Level::Cek);
        let all = [arsip, luas.clone()];
        let p = plan(&h, std::slice::from_ref(&luas), &all);
        assert_eq!(moved_by(&h, &p), [h.join("Library/Caches/besar/biasa")]);
    }

    #[test]
    fn execution_moves_only_what_confirmation_showed() {
        let h = home("plan");
        for rel in ["k/release.jks", "k/data", "d/old", "f", "tetap/x", "hilang"] {
            make(&h, &format!("Library/Caches/Homebrew/{rel}"), 1);
        }
        let mut brew = entry(&h, "brew", "Packages", "Library/Caches/Homebrew", Level::Aman);
        let plan = plan(&h, std::slice::from_ref(&brew), std::slice::from_ref(&brew));
        let root = h.join("Library/Caches/Homebrew");
        fs::remove_file(root.join("k/release.jks")).unwrap();
        make(&h, "Library/Caches/Homebrew/d/BARU", 1);
        fs::remove_file(root.join("f")).unwrap();
        make(&h, "Library/Caches/Homebrew/f/pengganti", 1);
        fs::remove_file(root.join("hilang")).unwrap();
        make(&h, "Library/Caches/Homebrew/muncul", 1);
        brew.targets.push(root.join("muncul"));
        assert_eq!(moved_by(&h, &plan), [root.join("tetap")]);
        let report = execute(&h, &plan, true, |_| panic!("dry-run tidak boleh memindah"));
        assert!(report[0].contains("1 item would move"), "{report:?}");
    }

    #[test]
    fn keystore_added_after_confirmation_is_caught_right_before_moving() {
        let h = home("late-jks");
        make(&h, "Library/Caches/Homebrew/a/x", 1);
        make(&h, "Library/Caches/Homebrew/b/y", 1);
        let brew = entry(&h, "brew", "Packages", "Library/Caches/Homebrew", Level::Aman);
        let plan = plan(&h, std::slice::from_ref(&brew), std::slice::from_ref(&brew));
        let root = h.join("Library/Caches/Homebrew");
        let mut moved = Vec::new();
        execute(&h, &plan, false, |p| {
            moved.push(p.to_path_buf());
            // Muncul saat target pertama sedang dipindah: target berikutnya harus diperiksa ulang.
            fs::write(root.join("b/rilis.jks"), "k").unwrap();
            Ok(())
        });
        assert_eq!(moved, [root.join("a")]);
    }
}
