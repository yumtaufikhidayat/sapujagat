# Sapu Jagat

<img src="assets/icon.png" alt="Ikon Sapu Jagat" width="96">

Pembersih berbasis terminal untuk macOS dan Linux (Debian, Red Hat, dan turunannya) yang menjelaskan dulu sebelum menghapus. Fokusnya sampah developer: Gradle, Android Studio, emulator, Xcode, Kotlin/Native, Homebrew, npm.

![Tampilan Sapu Jagat](screenshot.png)

## Kenapa aman

- Tiap temuan punya label: **AMAN**, **CEK DULU**, atau **JANGAN**. Item JANGAN tidak bisa dihapus.
- Bawaannya **dry-run**: hanya simulasi sampai kamu tekan Ctrl+D.
- File dipindah ke **Trash**, bukan dihapus permanen.
- Selalu ada konfirmasi. Hanya tombol `y` yang melanjutkan.
- Documents, Desktop, `.config`, `.local/share`, Downloads, SSH key, keystore, Keychain, dan symlink ditolak oleh kode.
- Item dilewati kalau Xcode, Android Studio, emulator, atau daemon Gradle terkait masih jalan.

Label AMAN berarti datanya bisa dibuat atau diunduh ulang. Tetap baca penjelasannya, dan punya backup.

## Cara install

1. Pasang kebutuhan dasar sesuai sistemmu.

   macOS:

   ```sh
   xcode-select --install
   ```

   Debian, Ubuntu, Linux Mint:

   ```sh
   sudo apt update && sudo apt install -y build-essential curl git procps
   ```

   Fedora, RHEL, Rocky, AlmaLinux:

   ```sh
   sudo dnf install -y gcc curl git procps-ng
   ```

2. Pasang Rust, lalu buka ulang terminal:

   ```sh
   curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
   ```

3. Pasang Sapu Jagat:

   ```sh
   cargo install --locked --git https://github.com/yumtaufikhidayat/sapujagat
   ```

4. Coba pindai tanpa menghapus apa pun:

   ```sh
   sapujagat --scan
   ```

5. Buka aplikasinya:

   ```sh
   sapujagat
   ```

Kalau muncul `command not found`, tambahkan `export PATH="$HOME/.cargo/bin:$PATH"` ke `~/.zshrc` (macOS) atau `~/.bashrc` (Linux).

### Fitur tanya (opsional)

Tekan Shift+? untuk membuka chat. Obrolannya nyambung selama aplikasi terbuka, Ctrl+Delete menghapusnya, dan status Claude terlihat di bagian atas.

Pasang [Claude Code](https://code.claude.com/docs/en/setup), jalankan `claude` sekali untuk login, lalu tekan Shift+? di Sapu Jagat.

- Pertanyaan memakai akun dan kuota Claude Code kamu sendiri.
- Yang dikirim: pertanyaanmu serta nama, folder, ukuran, level, dan catatan item yang disorot, ditambah maksimal 6 tanya jawab sebelumnya. Isi file tidak dibaca.
- Semua tool Claude dimatikan, jadi ia tidak bisa menyentuh file. Jawabannya bisa salah, label di aplikasi yang jadi pegangan.

## Tombol

| Tombol | Fungsi |
| --- | --- |
| Enter | Kirim |
| ↑/↓ | Gulir |
| Esc | Tutup |
| Ctrl+Delete | Hapus |
| Spasi | Pilih (seleksi) |
| Ctrl+A | Pilih semua aman |
| Ctrl+C | Bersihkan |
| Ctrl+D | Dry-run |
| Shift+? | Bantuan |
| Tab | Kategori |
| Ctrl+R | Pindai |
| Ctrl+Q | Keluar |

**Tab: Kategori** berpindah kelompok di panel kiri (Semua, Android, Xcode, Paket, Sistem, Kustom) untuk menyaring daftar. Shift+Tab mundur.

Di macOS, pakai **Ctrl**. Tombol Cmd biasanya diambil terminal (misalnya Cmd+Q menutup terminalnya). Kalau terminalmu meneruskan Cmd, Sapu Jagat menerimanya, dan tulisan di layar bisa diganti lewat `modifier = "Cmd"` di config.

Mouse juga bisa: klik kategori, klik item, klik kotak centang, dan scroll.

## Kustomisasi

```sh
sapujagat --init
nano ~/.config/sapujagat/config.toml
```

Yang bisa diatur: tema (`catppuccin-mocha`, `gruvbox`, `terminal`), warna aksen, tombol, aturan yang dimatikan, dan folder tambahan. Folder tambahan selalu berlevel CEK DULU, dan isinya yang memuat keystore atau repo git dilewati. Lihat [config.example.toml](config.example.toml).

## Di Linux

- Yang dipindai: Gradle, Android Studio, emulator, system image, Kotlin/Native, Maven local, npm, Yarn, pip, thumbnail, dan Downloads.
- Cache APT dan DNF berlabel **MANUAL**: hanya ditampilkan bersama perintah `sudo`-nya. Jangan jalankan Sapu Jagat dengan `sudo`.
- Lokasi yang dipakai adalah lokasi bawaan. SDK atau cache yang kamu pindahkan tidak terdeteksi, tambahkan lewat folder kustom.
- Kosongkan Trash lewat file manager. Di server tanpa desktop, file ada di `~/.local/share/Trash`.

## Catatan

- Ruang disk baru lega setelah Trash dikosongkan.
- Di macOS, kalau ada folder bertanda `+` atau gagal dipindah, beri terminalmu Full Disk Access di System Settings > Privacy & Security, kalau kamu memang mau.
- Mengembalikan file: buka Trash lalu seret ke folder asalnya. Opsi "Put Back" mungkin tidak muncul.

## Update (ambil versi terbaru)

Tutup Sapu Jagat, lalu:

```sh
sapujagat --version
cargo install --locked --force --git https://github.com/yumtaufikhidayat/sapujagat
sapujagat --version
```

Config di `~/.config/sapujagat/config.toml` tidak tersentuh. Nomor versi bisa sama kalau perubahannya belum dirilis sebagai versi baru.

## Upgrade

**Pindah ke versi rilis tertentu** (termasuk turun versi). Ganti `v0.2.0` dengan tag yang ada di halaman Releases atau Tags repo:

```sh
cargo install --locked --force --git https://github.com/yumtaufikhidayat/sapujagat --tag v0.2.0
```

**Upgrade Rust**, kalau install atau update gagal karena versi Rust terlalu lama:

```sh
rustup update stable
```

## Uninstall

1. Hapus aplikasinya:

   ```sh
   cargo uninstall sapujagat
   ```

2. Hapus config, kalau tidak dipakai lagi:

   ```sh
   rm -rf ~/.config/sapujagat
   ```

3. Opsional, hapus Rust juga. Lewati kalau kamu memakainya untuk hal lain:

   ```sh
   rustup self uninstall
   ```

File yang pernah dipindah Sapu Jagat tetap ada di Trash sampai kamu kosongkan.

## Lisensi

MIT
