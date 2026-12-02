# Panduan Tester Beta ClipperHelper (Indonesia)

Terima kasih sudah ikut menguji **ClipperHelper** versi Beta awal! Aplikasi ini membantu mengubah VOD livestream YouTube menjadi klip vertikal `9:16` siap unggah lengkap dengan subtitle/caption langsung di laptop kamu.

---

## 1. Kebutuhan Sistem (Minimum & Rekomendasi)

- **Sistem Operasi:** Windows 10 (1803+) atau Windows 11 — **64-bit (x64)**
- **RAM:** Minimal **8 GB** (disarankan ≥ 8 GB agar model caption `small-q5_1` berjalan lancar; di bawah 8 GB otomatis memakai model `base` yang lebih ringan)
- **Ruang Disk Kosong:** Minimal **5 GB** bebas (untuk komponen sidecar, model Whisper, cache video sementara, dan hasil ekspor)
- **WebView2:** Biasanya sudah terpasang di Windows 10/11 modern

---

## 2. Langkah Instalasi

1. Unduh installer versi Beta dari tautan berikut:  
   **`[TAUTAN INSTALLER BETA — akan diisi pada rilis Beta 0]`**
2. Jalankan file installer dan ikuti petunjuk hingga selesai.
3. Jika muncul peringatan Windows SmartScreen (*"Windows protected your PC"*), klik **More info** -> **Run anyway** (installer Beta awal belum menggunakan sertifikat penandatanganan komersial).

---

## 3. Pertama Kali Membuka Aplikasi

1. **Pasang Komponen Wajib:**  
   Saat pertama kali masuk, buka halaman **Komponen** (atau ikuti tombol pemasangan otomatis) untuk mengunduh `ffmpeg`, `yt-dlp`, `qjs`, `whisper-cli`, dan model Whisper. Semua file dicek integritasnya dengan SHA-256.
2. **Drive `C:` Hampir Penuh? Pilih Folder Data Lain:**  
   Jika ruang kosong di drive `C:` kurang dari ~5 GB, buka **Pengaturan / Komponen → Pilih Folder Data** dan arahkan ke drive lain (misalnya `D:\ClipperHelperData` — hindari folder yang disinkronkan terus-menerus seperti OneDrive jika memungkinkan).

---

## 4. Cara Membuat Klip Pertama Kamu

1. **Tempel Link YouTube VOD:**  
   Salin link siaran/VOD YouTube yang sudah selesai (bukan *live* yang masih berlangsung dan bukan konten khusus *members-only*), lalu klik **Periksa**.
2. **Pilih Rentang Waktu:**  
   Putar pratinjau, tentukan titik **Mulai** dan **Selesai** klip (maksimal 5 menit untuk versi Beta agar unduhan cepat), lalu klik **Lanjut ke Unduh**.
3. **Edit Potongan & Crop 9:16:**  
   Setelah masuk **Editor**, rapikan titik `In` / `Out` (`I` / `O` atau seret handle), lalu seret kotak crop vertikal `9:16` dan atur **Zoom** agar subjek pas di tengah. Perubahan tersimpan otomatis dan bisa **Urungkan (`Ctrl+Z`)**.
4. **Buat Caption Otomatis (Lokal):**  
   - Buka tab **Caption** -> lihat perkiraan waktu -> klik **Buat caption otomatis**.  
   - Setelah selesai, klik kata untuk melompat ke detik audio-nya, edit teks yang salah ketik, geser timing (`±50 ms`), atau pilih preset gaya (**Bersih**, **Tebal**, **Kotak**).  
   - Gunakan tombol **Pratinjau akurat** untuk melihat hasil burn-in ASS asli selama 5 detik sebelum ekspor penuh.
5. **Ekspor Video MP4:**  
   Klik **Ekspor** -> cek perkiraan ukuran & folder tujuan (`%USERPROFILE%\Videos\ClipperHelper\`) -> klik **Mulai Ekspor**. Setelah selesai, klik **Putar** atau **Buka Folder**.

---

## 5. Jika Terjadi Masalah / Error

Jika proses unduh, caption, atau ekspor gagal atau terasa sangat lambat:
1. Buka tab **Diagnostik** di aplikasi.
2. Tuliskan singkat di kolom catatan apa yang sedang kamu lakukan (misalnya: *"Gagal ekspor setelah tambah caption"*).
3. Klik **Salin laporan** (atau **Simpan laporan (.txt)**).
4. Tempelkan hasil laporan tersebut ke grup feedback Beta.

> **Tips:** Jika muncul error `E_COMPONENT_MISSING` atau komponen tiba-tiba hilang setelah update, kemungkinan Windows Defender / antivirus mengkarantina `yt-dlp.exe` atau `ffmpeg.exe`. Klik tombol **Perbaiki (Repair)** di banner error atau halaman **Komponen**.

---

## 6. Batasan Versi Beta Saat Ini (Diketahui)

- **Sumber Video:** Baru mendukung **YouTube VOD publik** (belum mendukung file lokal langsung, TikTok/Twitch, atau video berbayar/members-only/usia terbatas).
- **Template & Overlays:** Template kampanye lengkap, mode layout `split` / `blur_fit`, serta overlay logo/teks tambahan menyusul di milestone berikutnya (**M2**).
- **Akurasi Caption Otomatis:** Bahasa gaul gaming Indonesia, suara tumpang-tindih, atau musik keras masih bisa keliru — silakan edit kata langsung di panel Caption sebelum ekspor. (Teks eksplisit dari pembicara juga tidak disensor otomatis di versi ini.)
- **Emoji:** Untuk sementara emoji pada caption dihapus saat render ekspor karena keterbatasan font bawaan.

---

## 7. Ringkasan Privasi

- **100% Pemrosesan Lokal:** Unduhan video, audio, transkrip teks percakapan, editan caption, dan file hasil ekspor **hanya tersimpan di PC kamu** dan **tidak pernah dikirim ke server mana pun**.
- **Diagnostik Aman:** Laporan **Diagnostik** dibuat 100% offline. Laporan hanya berisi profil perangkat, kode error ter-redaksi (nama user Windows disamarkan), serta metrik angka (seperti rasio edit caption dan kecepatan render) — **tanpa isi teks caption**, **tanpa link video mentah**, dan hanya dikirim jika kamu sendiri menyalin dan membagikannya.
