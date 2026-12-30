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
            Level::Aman => "AMAN",
            Level::Cek => "CEK DULU",
            Level::Jangan => "JANGAN",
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
     "Hasil build lama. Dibuat ulang saat build, build pertama jadi lebih lambat.", GRADLE),
    ("gradle-daemon", "Android", "Log Gradle daemon", ".gradle/daemon", Level::Aman,
     "Log dan catatan daemon. Hentikan daemon dulu: ./gradlew --stop", GRADLE),
    ("gradle-modules", "Android", "Dependency Gradle", ".gradle/caches/modules-2", Level::Cek,
     "Semua library diunduh ulang. Butuh internet, dan library yang sudah hilang dari repository tidak bisa diambil lagi.", GRADLE),
    ("gradle-wrapper", "Android", "Distribusi Gradle wrapper", ".gradle/wrapper/dists", Level::Cek,
     "Versi Gradle diunduh ulang saat proyek lama dibuka.", GRADLE),
    ("avd", "Android", "Emulator (AVD)", ".android/avd", Level::Cek,
     "Data di dalam emulator ikut hilang dan emulator harus dibuat lagi. Lebih rapi lewat Device Manager.", EMULATOR),
    ("konan", "Android", "Kotlin/Native (.konan)", ".konan", Level::Cek,
     "Toolchain KMP iOS diunduh ulang, ukurannya besar.", GRADLE),
    ("maven-local", "Android", "Maven local", ".m2/repository", Level::Cek,
     "Library yang kamu publish ke mavenLocal ikut hilang.", GRADLE),
    ("npm", "Paket", "Cache npm", ".npm/_cacache", Level::Aman,
     "Paket diunduh ulang saat dibutuhkan.", None),
    ("downloads", "Sistem", "Downloads", "Downloads", Level::Jangan,
     "File pribadi. Cek sendiri di Finder.", None),
];

#[cfg(target_os = "macos")]
#[rustfmt::skip]
const PLATFORM: &[Row] = &[
    ("studio-cache", "Android", "Cache Android Studio", "Library/Caches/Google/AndroidStudio*", Level::Cek,
     "Studio akan indexing ulang. Cache juga menyimpan Local History, jadi riwayat perubahan file bisa hilang.", STUDIO),
    ("system-images", "Android", "System image SDK", "Library/Android/sdk/system-images", Level::Cek,
     "Emulator yang memakai image ini tidak bisa jalan. Lebih rapi lewat SDK Manager.", EMULATOR),
    ("derived-data", "Xcode", "DerivedData", "Library/Developer/Xcode/DerivedData", Level::Aman,
     "Hasil build dan index Xcode. Dibuat ulang otomatis.", XCODE),
    ("device-support", "Xcode", "iOS DeviceSupport", "Library/Developer/Xcode/iOS DeviceSupport", Level::Cek,
     "Simbol debug per versi iOS. Disalin ulang saat device dicolok. Crash log versi lama jadi sulit dibaca.", XCODE),
    ("simulator-cache", "Xcode", "Cache Simulator", "Library/Developer/CoreSimulator/Caches", Level::Cek,
     "Dibuat ulang saat simulator dipakai. Tutup Simulator dulu.", XCODE),
    ("xcode-archives", "Xcode", "Xcode Archives", "Library/Developer/Xcode/Archives", Level::Jangan,
     "Berisi dSYM untuk rilis yang sudah dipublish. Kalau hilang, crash report tidak bisa diterjemahkan.", None),
    ("brew", "Paket", "Cache Homebrew", "Library/Caches/Homebrew", Level::Aman,
     "Installer yang sudah diunduh. Alternatif resmi: brew cleanup", None),
    ("yarn", "Paket", "Cache Yarn", "Library/Caches/Yarn", Level::Aman,
     "Paket diunduh ulang saat dibutuhkan.", None),
    ("pip", "Paket", "Cache pip", "Library/Caches/pip", Level::Aman,
     "Paket diunduh ulang saat dibutuhkan.", None),
    ("cocoapods", "Paket", "Cache CocoaPods", "Library/Caches/CocoaPods", Level::Aman,
     "Pod diunduh ulang saat pod install.", None),
    ("logs", "Sistem", "Log aplikasi", "Library/Logs", Level::Cek,
     "Aman kalau kamu tidak sedang menelusuri bug yang butuh log lama.", None),
];

/// Fokus Debian dan Red Hat beserta turunannya.
#[cfg(not(target_os = "macos"))]
#[rustfmt::skip]
const PLATFORM: &[Row] = &[
    ("studio-cache", "Android", "Cache Android Studio", ".cache/Google/AndroidStudio*", Level::Cek,
     "Studio akan indexing ulang. Cache juga menyimpan Local History, jadi riwayat perubahan file bisa hilang.", STUDIO),
    ("system-images", "Android", "System image SDK", "Android/Sdk/system-images", Level::Cek,
     "Emulator yang memakai image ini tidak bisa jalan. Lebih rapi lewat SDK Manager.", EMULATOR),
    ("yarn", "Paket", "Cache Yarn", ".cache/yarn", Level::Aman,
     "Paket diunduh ulang saat dibutuhkan.", None),
    ("pip", "Paket", "Cache pip", ".cache/pip", Level::Aman,
     "Paket diunduh ulang saat dibutuhkan.", None),
    ("thumbnails", "Sistem", "Thumbnail", ".cache/thumbnails", Level::Aman,
     "Gambar kecil di file manager. Dibuat ulang saat folder dibuka.", None),
    ("apt-cache", "Sistem", "Cache APT", "/var/cache/apt/archives", Level::Manual,
     "Milik sistem, Sapu Jagat tidak menyentuhnya. Jalankan sendiri: sudo apt clean", None),
    ("dnf-cache", "Sistem", "Cache DNF", "/var/cache/dnf", Level::Manual,
     "Milik sistem, Sapu Jagat tidak menyentuhnya. Jalankan sendiri: sudo dnf clean all", None),
    ("dnf5-cache", "Sistem", "Cache DNF 5", "/var/cache/libdnf5", Level::Manual,
     "Milik sistem, Sapu Jagat tidak menyentuhnya. Jalankan sendiri: sudo dnf clean all", None),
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
