# Beta 0 Verification Plan & Checklist

Checklist verifikasi **Beta 0 (`0.1.0-beta.1`)** sebelum installer dibagikan ke 2–3 teman beta.

---

## A. Persiapan Artefak Rilis & Key Ceremony (Dilakukan di PC Maintainer)

- [ ] Jalankan key ceremony offline sesuai [docs/runbooks/release.md](../runbooks/release.md):
  - `node tools/src/keygen.js --out-dir <PATH_AMAN_DI_LUAR_REPO>`
  - Simpan dua salinan terenkripsi untuk `manifest-active.priv.hex` dan `manifest-next.priv.hex`.
  - Tanam **hanya kunci publik** (`CLIPPER_MANIFEST_ACTIVE_PUB_HEX`, `CLIPPER_MANIFEST_NEXT_PUB_HEX`) atau build dengan env var terkait; private key tidak pernah masuk Git/CI.
- [ ] Pastikan repositori publik `github.com/<owner>/clipper-helper-releases` aktif sesuai [docs/runbooks/hosting.md](../runbooks/hosting.md):
  - Asset FFmpeg BtbN LGPLv3 shared + arsip kode sumber + teks lisensi + build info terunggah sebagai mirror stabil.
  - Jalankan `node tools/src/build-beta-manifest.js --sequence <N+1> --key <PATH_KEY> ...` untuk menghasilkan `manifest.json` + `manifest.json.sig` (`channel: "beta"`).
  - Verifikasi semua URL manifest: `node tools/src/verify-manifest-urls.js --manifest <path-ke-manifest.json>`.
- [ ] Jalankan workflow `.github/workflows/release.yml` via `workflow_dispatch`:
  - Unduh dari Draft Release: `ClipperHelper_0.1.0-beta.1_x64-setup.exe`, `SHA256SUMS.txt`, dan `verify-installer.ps1`.
- [ ] Verifikasi checksum lokal sebelum menyebar link:
  - `powershell -ExecutionPolicy Bypass -File .\verify-installer.ps1` → `[OK] Checksum SHA-256 COCOK`.

---

## B. Uji Windows Sandbox (`tools/beta0-sandbox.wsb`)

> **Prasyarat host:** Windows 10/11 Pro/Enterprise dengan fitur **Windows Sandbox** aktif. Siapkan `release-artifacts\` berisi `.exe`, `SHA256SUMS.txt`, dan `verify-installer.ps1` (atau ubah `<HostFolder>` di [`tools/beta0-sandbox.wsb`](../../tools/beta0-sandbox.wsb)).

### Keterbatasan yang Diharapkan di Windows Sandbox

| Area | Kondisi di Windows Sandbox | Ekspektasi di Pengujian |
| --- | --- | --- |
| GPU hardware encoders (`h264_nvenc`, `h264_qsv`, `h264_amf`) | Sandbox bawaan berjalan dengan `<VGpu>Disable</VGpu>` (adapter display software) sehingga encoder hardware tidak tersedia | **Fallback ke `h264_mf` (Media Foundation CPU/software) diharapkan terjadi otomatis** pada export pertama dengan banner notice fallback; render + `ffprobe` verify tetap sukses |
| Kapasitas disk Sandbox | Disk dinamis Sandbox relatif terbatas (umumnya ~40 GB total, tergantung ruang host C:) | Bundled installer `249.64 MiB` (terpasang `390.85 MiB` di `Programs\ClipperHelper`, tanpa duplikasi ke `%LOCALAPPDATA%`); sisakan cukup ruang untuk klip uji pendek (15–30 dtk) |
| State setelah jendela Sandbox ditutup | Seluruh instalasi & `%LOCALAPPDATA%` terhapus saat Sandbox ditutup | Uji siklus uninstall **di dalam sesi Sandbox yang sama** sebelum menutup jendela |
| Kecepatan Whisper | Tidak ada akselerasi GPU / iGPU; CPU VM virtualized | Gunakan model `base` dan rentang uji singkat (15–20 dtk) agar transkripsi selesai cepat |

### Langkah Uji di Windows Sandbox

1. [ ] **Fase 1 (Offline First-Launch):** Buka `tools/beta0-sandbox.wsb` (`<Networking>Disable</Networking>`); folder `ClipperHelper-Beta0` terbuka di Desktop Sandbox (hanya-baca).
2. [ ] Salin ketiga file ke Desktop/Downloads di dalam Sandbox (atau jalankan langsung verifikasi di folder mapped):
   - Jalankan `powershell -ExecutionPolicy Bypass -File .\verify-installer.ps1` → pastikan `[OK] Checksum SHA-256 COCOK`.
3. [ ] Jalankan `ClipperHelper_0.1.0-beta.1_x64-setup.exe` (offline):
   - Catat jika muncul SmartScreen (*More info → Run anyway*).
   - Pastikan **tidak muncul prompt UAC Administrator** (`currentUser` NSIS).
   - Pastikan pintasan **Start Menu → ClipperHelper** dibuat, `<install_dir>\resources\` + `<install_dir>\licenses\` terpasang (`~391 MiB` total), dan WebView2 berjalan lancar.
4. [ ] Peluncuran pertama **tanpa jaringan** (`Networking=Disable`):
   - Modal **Pemberitahuan Awal** muncul memblokir halaman utama dengan 3 poin (hak konten, unduhan lokal di PC, privasi Diagnostik).
   - Klik **Saya mengerti** → modal tertutup; tutup lalu buka ulang aplikasi di Sandbox → modal **tidak muncul lagi**; cek tombol **Baca Pemberitahuan Awal** di **Pengaturan** dapat membukanya kembali.
5. [ ] Kesiapan komponen bawaan & **Pembaruan komponen** (tanpa unduhan awal):
   - **Beranda** langsung menampilkan komponen **Siap** (tanpa pesan error startup atau banner *"Pasang komponen dulu"*).
   - Tab **Pembaruan komponen** menampilkan `yt-dlp`, `qjs`, `ffmpeg`, `whisper-cli`, dan `ggml-small-q5_1.bin` berstatus **Siap** / **Hash terverifikasi** dengan lencana **Bawaan**, tanpa popup error jaringan.
   - *(Opsional uji kerusakan berkas)* Hapus `qjs.exe` di `<install_dir>\resources\components\qjs\...`, restart → **Beranda** memunculkan gate **Pasang komponen dulu** dengan aksi **Perbaiki** (ulangi uji pulih offline ketika versi unduhan rusak dan seed utuh).
6. [ ] Halaman **Tentang**:
   - Buka tab **Tentang**, verifikasi versi `0.1.0-beta.1`, Build ID non-kosong, Lokasi Data, versi semua komponen (`bundled`), tautan Panduan Beta, informasi sumber/penggantian FFmpeg LGPLv3 (`licenses/ffmpeg/` & `CLIPPER_FFMPEG_PATH`), teks `THIRD_PARTY_NOTICES`, dan tombol **Salin info versi**.
7. [ ] **Fase 2 (Online YouTube + Export End-to-End):** Tutup Sandbox lalu buka `tools/beta0-sandbox-online.wsb` (`<Networking>Enable</Networking>`), pasang cepat ke Sandbox baru, lalu jalankan alur klip dari link YouTube → rentang → generate → editor (`Bingkai & Crop`, `Caption`, preset `Bersih` / `Tebal` / `Kotak`, posisi caption default ~62–70%, indikator `Kualitas: baik/sedang/buram`) → **Pratinjau akurat** → **Export**.
   - Catat fallback encoder ke `h264_mf` (diharapkan di Sandbox), pastikan dimensi hasil explicit `1080×1920`, dan putar hasil MP4 lewat **Putar** / **Buka folder**.
8. [ ] Laporan **Diagnostik**:
   - Buka tab **Diagnostik → Salin laporan**, tempel ke Notepad di Sandbox dan pastikan tidak ada username Windows (`WDAGUtilityAccount`), URL penuh, atau token; pastikan bagian `### Caption` / `Summary` serta dimensi export `dim=1080x1920` tercatat.
9. [ ] Uji Uninstaller (`Add/Remove Programs → ClipperHelper → Uninstall`):
   - **Kasus A (Default Keep):** pilih **No** saat ditanya hapus data → pastikan folder aplikasi di `%LOCALAPPDATA%\Programs\ClipperHelper` (termasuk `resources/` bawaan dan `licenses/`) terhapus bersih, sedangkan `%LOCALAPPDATA%\ClipperHelper` **tetap utuh**.
   - **Kasus B (Custom DataRoot via `bootstrap.json`):** jika `bootstrap.json` menunjuk folder kustom (mis. `C:\ClipperSandboxData`), jalankan uninstall → pastikan uninstaller menampilkan **dialog peringatan dengan path exact `C:\ClipperSandboxData`** dan default **No (Pertahankan data)**.

---

## C. Uji Tambahan di PC Utama Host (Real Hardware)

- [ ] Ulangi verifikasi checksum, SmartScreen check, instalasi per-user, pasang komponen dari host publik `clipper-helper-releases`.
- [ ] Uji encoder hardware nyata (`h264_nvenc` / `h264_qsv` / `h264_amf`) saat export MP4 1080×1920@60.
- [ ] Uji ganti lokasi data via `Pengaturan → Pilih lokasi data lain` → restart → verifikasi `Tentang` & `bootstrap.json` menunjuk folder baru.
- [ ] Kumpulkan screenshot setiap tahap penerimaan untuk catatan rilis.
