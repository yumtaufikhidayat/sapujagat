//! Daftar aturan bawaan. Level ditentukan di sini, bukan oleh AI.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    /// Dibuat ulang otomatis oleh alatnya.
    Aman,
    /// Bisa dihapus, tapi ada akibatnya.
    Cek,
    /// Hanya ditampilkan. Aplikasi tidak pernah menghapusnya.
    Jangan,
    /// Milik sistem. Pengguna menjalankan perintahnya sendiri.
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    Manual,
}

impl Level {
    pub fn removable(self) -> bool {
        matches!(self, Level::Aman | Level::Cek)
    }

    pub fn label(self) -> &'static str {
        match self {
            Level::Aman => "SAFE",
            Level::Cek => "REVIEW",
            Level::Jangan => "KEEP",
            Level::Manual => "MANUAL",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Rule {
    pub id: String,
    pub category: String,
    pub name: String,
    /// Relatif terhadap folder home. Komponen terakhir boleh diakhiri `*`.
    pub path: String,
    pub level: Level,
    pub note: String,
    /// Pola `pgrep -f`. Kalau prosesnya jalan, item dilewati.
    pub busy: Option<&'static str>,
}

const GRADLE: Option<&str> = Some("GradleDaemon|KotlinCompileDaemon");
const STUDIO: Option<&str> = Some("Android Studio.*/Contents/MacOS/studio|android-studio[^ ]*/(bin|jbr)/");
#[cfg(target_os = "macos")]
const XCODE: Option<&str> = Some("Xcode.app/Contents/MacOS/Xcode|xcodebuild");
const EMULATOR: Option<&str> = Some("qemu-system");

type Row = (
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    Level,
    &'static str,
    Option<&'static str>,
);

/// Sama di macOS dan Linux.
#[rustfmt::skip]
const SHARED: &[Row] = &[
    ("gradle-build-cache", "Android", "Gradle build cache", ".gradle/caches/build-cache-1", Level::Aman,
     "Old build outputs. Rebuilt automatically on the next build, though the first build will be slower.", GRADLE),
    ("gradle-daemon", "Android", "Gradle daemon logs", ".gradle/daemon", Level::Aman,
     "Daemon logs and status files. Stop the daemon first: ./gradlew --stop", GRADLE),
    ("gradle-modules", "Android", "Gradle dependencies", ".gradle/caches/modules-2", Level::Cek,
     "All libraries will be re-downloaded. Needs internet, and libraries removed from repositories cannot be fetched again.", GRADLE),
    ("gradle-wrapper", "Android", "Gradle wrapper distributions", ".gradle/wrapper/dists", Level::Cek,
     "Gradle versions will be re-downloaded when opening older projects.", GRADLE),
    ("avd", "Android", "Emulators (AVD)", ".android/avd", Level::Cek,
     "Data inside emulators will be lost and emulators must be recreated. Prefer removing via Device Manager.", EMULATOR),
    ("konan", "Android", "Kotlin/Native (.konan)", ".konan", Level::Cek,
     "KMP iOS toolchains will be re-downloaded; they are large.", GRADLE),
    ("maven-local", "Android", "Maven local", ".m2/repository", Level::Cek,
     "Libraries you published to mavenLocal will be lost.", GRADLE),
    ("npm", "Packages", "npm cache", ".npm/_cacache", Level::Aman,
     "Packages are re-downloaded when needed.", None),
    ("downloads", "System", "Downloads", "Downloads", Level::Jangan,
     "Personal files. Check them yourself in your file manager.", None),
];

#[cfg(target_os = "macos")]
#[rustfmt::skip]
const PLATFORM: &[Row] = &[
    ("studio-cache", "Android", "Android Studio cache", "Library/Caches/Google/AndroidStudio*", Level::Cek,
     "Android Studio will re-index. This cache also stores Local History, so file change history may be lost.", STUDIO),
    ("system-images", "Android", "SDK system images", "Library/Android/sdk/system-images", Level::Cek,
     "Emulators using these images will not run. Prefer removing via SDK Manager.", EMULATOR),
    ("derived-data", "Xcode", "DerivedData", "Library/Developer/Xcode/DerivedData", Level::Aman,
     "Xcode build outputs and indexes. Recreated automatically.", XCODE),
    ("device-support", "Xcode", "iOS DeviceSupport", "Library/Developer/Xcode/iOS DeviceSupport", Level::Cek,
     "Debug symbols per iOS version. Recopied when a device is plugged in. Older crash logs become harder to read.", XCODE),
    ("simulator-cache", "Xcode", "Simulator cache", "Library/Developer/CoreSimulator/Caches", Level::Cek,
     "Recreated when Simulator is used. Quit Simulator first.", XCODE),
    ("xcode-archives", "Xcode", "Xcode Archives", "Library/Developer/Xcode/Archives", Level::Jangan,
     "Contains dSYMs for published releases. If lost, crash reports cannot be symbolicated.", None),
    ("brew", "Packages", "Homebrew cache", "Library/Caches/Homebrew", Level::Aman,
     "Downloaded installers. Official alternative: brew cleanup", None),
    ("yarn", "Packages", "Yarn cache", "Library/Caches/Yarn", Level::Aman,
     "Packages are re-downloaded when needed.", None),
    ("pip", "Packages", "pip cache", "Library/Caches/pip", Level::Aman,
     "Packages are re-downloaded when needed.", None),
    ("cocoapods", "Packages", "CocoaPods cache", "Library/Caches/CocoaPods", Level::Aman,
     "Pods are re-downloaded on pod install.", None),
    ("logs", "System", "App logs", "Library/Logs", Level::Cek,
     "Safe if you are not currently investigating a bug that needs old logs.", None),
];

/// Fokus Debian dan Red Hat beserta turunannya.
#[cfg(not(target_os = "macos"))]
#[rustfmt::skip]
const PLATFORM: &[Row] = &[
    ("studio-cache", "Android", "Android Studio cache", ".cache/Google/AndroidStudio*", Level::Cek,
     "Android Studio will re-index. This cache also stores Local History, so file change history may be lost.", STUDIO),
    ("system-images", "Android", "SDK system images", "Android/Sdk/system-images", Level::Cek,
     "Emulators using these images will not run. Prefer removing via SDK Manager.", EMULATOR),
    ("yarn", "Packages", "Yarn cache", ".cache/yarn", Level::Aman,
     "Packages are re-downloaded when needed.", None),
    ("pip", "Packages", "pip cache", ".cache/pip", Level::Aman,
     "Packages are re-downloaded when needed.", None),
    ("thumbnails", "System", "Thumbnails", ".cache/thumbnails", Level::Aman,
     "Small previews in your file manager. Recreated when folders are opened.", None),
    ("apt-cache", "System", "APT cache", "/var/cache/apt/archives", Level::Manual,
     "Owned by the system; Sapu Jagat does not touch it. Run it yourself: sudo apt clean", None),
    ("dnf-cache", "System", "DNF cache", "/var/cache/dnf", Level::Manual,
     "Owned by the system; Sapu Jagat does not touch it. Run it yourself: sudo dnf clean all", None),
    ("dnf5-cache", "System", "DNF 5 cache", "/var/cache/libdnf5", Level::Manual,
     "Owned by the system; Sapu Jagat does not touch it. Run it yourself: sudo dnf clean all", None),
];

pub fn builtin() -> Vec<Rule> {
    SHARED
        .iter()
        .chain(PLATFORM)
        .map(|&(id, category, name, path, level, note, busy)| Rule {
            id: id.into(),
            category: category.into(),
            name: name.into(),
            path: path.into(),
            level,
            note: note.into(),
            busy,
        })
        .collect()
}
