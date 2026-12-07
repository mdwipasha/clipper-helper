# ClipperHelper Beta 0 — Panduan Penguji & Teman Beta

Terima kasih sudah ikut menguji **ClipperHelper `0.1.0-beta.1` (Beta 0)** di Windows.
Panduan ini berisi langkah verifikasi file, instalasi aman tanpa hak admin, pengaturan folder data jika penyimpanan utama terbatas, hingga cara mengirim laporan Diagnostik.

---

## 1. Unduh Installer & File Pendamping

Unduh 3 file berikut dari tautan rilis yang diberikan ke **satu folder yang sama** (misalnya `Downloads\ClipperHelper-Beta0`):

- **`ClipperHelper_0.1.0-beta.1_x64-setup.exe`** (~250 MiB, sudah memuat komponen inti & model suara; ~391 MiB setelah terpasang) — `<LINK_RILIS_DRAFT_ATAU_BETA_DISINI>`
- **`SHA256SUMS.txt`** — daftar hash SHA-256 resmi
- **`verify-installer.ps1`** — skrip PowerShell pemeriksa keaslian file

---

## 2. Verifikasi Checksum SHA-256 Sebelum Instalasi

Karena Beta 0 ini berstatus **unsigned**, memeriksa checksum memastikan file yang kamu terima identik 100% dengan hasil build resmi dan tidak korup saat unduhan.

1. Buka folder tempat ketiga file diunduh.
2. Klik kanan **`verify-installer.ps1`** → pilih **Run with PowerShell**, **atau** buka PowerShell di folder tersebut lalu jalankan:

   ```powershell
   powershell -ExecutionPolicy Bypass -File .\verify-installer.ps1
   ```

3. Pastikan output menampilkan:

   ```text
   [OK] Checksum SHA-256 COCOK. File installer utuh dan belum dimodifikasi.
   ```

> **Peringatan:** Jika tertulis **`[GAGAL] Checksum SHA-256 TIDAK COCOK`**, **jangan jalankan installer** tersebut — hapus dan unduh ulang.

---

## 3. Instalasi, Windows SmartScreen & Antivirus

1. Jalankan `ClipperHelper_0.1.0-beta.1_x64-setup.exe`.
2. **Windows SmartScreen:** Karena installer Beta 0 belum ditandatangani dengan sertifikat Authenticode komersial, Windows biasanya menampilkan popup *"Windows protected your PC"*:
   - Klik **More info** (*Info selengkapnya*).
   - Klik **Run anyway** (*Tetap jalankan*).
3. **Antivirus False Positive:** Sebagian antivirus/Windows Defender terkadang menandai `yt-dlp.exe` atau installer baru yang jarang diunduh. Jika Windows Defender memblokir:
   - Buka **Windows Security → Virus & threat protection → Protection history**, pastikan bukan deteksi berbahaya lain, lalu pilih **Allow** untuk komponen resmi di folder data ClipperHelper.
4. **Tanpa hak Administrator:** Installer memakai mode **per-user** (`currentUser`), memasang aplikasi ke `%LOCALAPPDATA%\Programs\ClipperHelper` dan membuat pintasan di **Start Menu → ClipperHelper**.
5. **WebView2 Runtime:** Pada Windows 10 lama yang belum memiliki *Microsoft Edge WebView2 Runtime*, installer akan mengunduh WebView2 Evergreen Bootstrapper (~beberapa MB) secara otomatis saat proses pasang (membutuhkan koneksi internet). Pada Windows 10 terbaru dan Windows 11, WebView2 sudah tersedia.

---

## 4. Peluncuran Pertama & Pemberitahuan Awal

Saat pertama kali dibuka, ClipperHelper menampilkan **Pemberitahuan Awal**:
1. Gunakan aplikasi **hanya untuk konten yang berhak kamu olah** (video milikmu sendiri atau materi kampanye resmi yang mengizinkan distribusi ulang).
2. Unduhan potongan video YouTube diproses **langsung di PC kamu** dengan koneksi internetmu sendiri.
3. Tidak ada laporan/telemetri yang dikirim otomatis; fitur **Diagnostik** hanya menyalin informasi yang telah disaring secara lokal.
4. Baca lalu klik **Saya mengerti** (kamu bisa membacanya kembali kapan saja lewat tab **Pengaturan**).

---

## 5. Kesiapan Komponen Bawaan & Pilih Folder Data (Jika Disk `C:` Sempit)

Seluruh komponen inti (`yt-dlp`, `qjs`, `FFmpeg`, `whisper-cli`, dan model suara `small-q5_1`) **sudah terpaket di dalam installer**, jadi kamu **tidak perlu mengunduh komponen apa pun saat pertama kali membuka aplikasi** — status di Beranda langsung **Siap**.

1. **Opsional — jika drive `C:` tersisa < 5 GB:**
   - Buka tab **Komponen** (atau **Pengaturan**) → klik **Pilih lokasi data lain** → pilih folder baru di drive lokal lain yang lebih lega (misalnya `D:\ClipperHelperData`) untuk menyimpan unduhan video YouTube, proyek, dan hasil cache. Jangan pilih folder OneDrive atau network share (`\\...`).
   - Lokasi baru disimpan di `%LOCALAPPDATA%\ClipperHelper\bootstrap.json` dan aktif setelah **aplikasi ditutup lalu dibuka ulang**.
2. **Opsional — Pembaruan komponen & Perbaikan offline:**
   - Tab **Komponen** (*Pembaruan komponen*) bersifat opsional untuk memeriksa versi terbaru (`Periksa pembaruan`) atau klik **Perbaiki** bila ada berkas yang terblokir antivirus (pemulihan berjalan offline dari paket bawaan).
   - Jika komputer memiliki RAM `< 6,5 GB`, kamu bisa mengunduh model `base` lebih ringan di tab **Pengaturan** / **Komponen**.

> **Catatan Windows N / KN:** Jika muncul pesan encoder `h264_mf` tidak tersedia, pasang *Media Feature Pack* lewat *Windows Settings → Apps → Optional features*.

---

## 6. Buat Klip Uji Coba (Ujung ke Ujung)

1. Di tab **Beranda**, tempel link VOD YouTube berdurasi panjang (> 15 menit) atau livestream yang sudah selesai → klik **Cek link**.
2. Klik **Lanjut**, tandai rentang **15–45 detik**, lalu klik **Lanjut ke unduh**.
3. Di **Editor**:
   - Atur **Bingkai & Crop** (coba geser & zoom — perhatikan indikator *Kualitas: baik / sedang / buram*).
   - Buka tab **Caption → Buat caption**, tunggu selesai, coba preset **Bersih / Tebal / Kotak**, lalu klik **Pratinjau akurat (5 dtk)**.
4. Klik **Export** → buka hasil MP4 di folder tujuan (`%USERPROFILE%\Videos\ClipperHelper` atau klik **Putar**).

---

## 7. Mengirim Laporan Diagnostik Jika Ada Masalah

Jika ada error atau hal aneh, **jangan kirim tangkapan layar terminal mentah saja** — gunakan fitur Diagnostik:

1. Buka tab **Diagnostik**.
2. Tulis singkat di kotak **"Apa yang sedang kamu lakukan?"** (contoh: *"Klik Buat caption lalu error di detik ke-10"*).
3. Klik **Salin laporan** (atau **Simpan sebagai file .txt** jika ingin melampirkan file).
   - *Yang disalin:* versi & build ID, OS/CPU/RAM/GPU, sisa ruang disk, versi komponen, log ringkas yang sudah **disaring** dari nama pengguna Windows, token, dan URL lengkap, serta (jika dicentang) ID video YouTube 11 karakter saja.
4. Tempel hasilnya ke chat/grup bersama:
   - Deskripsi singkat masalah atau video uji
   - Waktu/tahap saat gagal

---

## 8. Copot Pemasangan (Uninstall)

Buka **Settings → Apps → Installed apps → ClipperHelper → Uninstall**.
Uninstaller akan **bertanya apakah folder data ikut dihapus** (pilihan bawaan adalah **No / Pertahankan data**). Jika kamu memakai lokasi data kustom lewat `bootstrap.json`, uninstaller menampilkan **path folder kustom tersebut secara eksplisit** sebelum menghapus apa pun.
