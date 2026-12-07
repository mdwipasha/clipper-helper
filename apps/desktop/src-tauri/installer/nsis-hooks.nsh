; NSIS installer/uninstaller hooks for ClipperHelper Beta 0
; Referenced via bundle.windows.nsis.installerHooks in tauri.conf.json.
; Runs in per-user mode (currentUser, no Administrator elevation required).

; Reads "data_root" from "$LOCALAPPDATA\ClipperHelper\bootstrap.json" into $0.
; Sets $0 = "" if bootstrap.json does not exist or contains no data_root.
!macro _CLIPPER_READ_BOOTSTRAP
  StrCpy $0 ""
  IfFileExists "$LOCALAPPDATA\ClipperHelper\bootstrap.json" 0 _clipper_boot_done
    FileOpen $1 "$LOCALAPPDATA\ClipperHelper\bootstrap.json" r
    IfErrors _clipper_boot_done
    StrCpy $4 0
  _clipper_boot_loop:
    IntOp $4 $4 + 1
    IntCmp $4 32 _clipper_boot_close 0 _clipper_boot_close
    FileRead $1 $2
    IfErrors _clipper_boot_close
    ; Look for "data_root" anywhere on this line
    StrLen $5 $2
    StrCpy $6 0
  _clipper_find_key:
    StrCpy $7 $2 11 $6
    StrCmp $7 '"data_root"' _clipper_found_key
    IntOp $6 $6 + 1
    IntCmp $6 $5 _clipper_boot_loop 0 _clipper_boot_loop
    Goto _clipper_find_key

  _clipper_found_key:
    IntOp $6 $6 + 11
  _clipper_find_colon:
    StrCpy $7 $2 1 $6
    StrCmp $7 "" _clipper_boot_loop
    StrCmp $7 ":" _clipper_after_colon
    IntOp $6 $6 + 1
    Goto _clipper_find_colon

  _clipper_after_colon:
    IntOp $6 $6 + 1
  _clipper_find_quote:
    StrCpy $7 $2 1 $6
    StrCmp $7 "" _clipper_boot_loop
    StrCmp $7 '"' _clipper_read_val
    IntOp $6 $6 + 1
    Goto _clipper_find_quote

  _clipper_read_val:
    IntOp $6 $6 + 1
    StrCpy $0 ""
  _clipper_val_char:
    StrCpy $7 $2 1 $6
    StrCmp $7 "" _clipper_boot_close
    StrCmp $7 '"' _clipper_boot_close
    StrCmp $7 '\' _clipper_escape_char
    StrCpy $0 "$0$7"
    IntOp $6 $6 + 1
    Goto _clipper_val_char

  _clipper_escape_char:
    IntOp $6 $6 + 1
    StrCpy $7 $2 1 $6
    StrCmp $7 "" _clipper_boot_close
    StrCpy $0 "$0$7"
    IntOp $6 $6 + 1
    Goto _clipper_val_char

  _clipper_boot_close:
    FileClose $1
  _clipper_boot_done:
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
  ; Resolve custom DataRoot from bootstrap.json (if configured outside default).
  Push $0
  Push $1
  Push $2
  Push $4
  Push $5
  Push $6
  Push $7

  !insertmacro _CLIPPER_READ_BOOTSTRAP
  ; $0 now holds custom data_root path (or empty string).
  StrCmp $0 "" _clipper_check_default
  ; If bootstrap points to the default folder itself, handle via the default prompt below.
  StrCmp $0 "$LOCALAPPDATA\ClipperHelper" _clipper_check_default

  ; Never delete a user-chosen DataRoot outside the default without an explicit prompt showing the exact path.
  ; MB_DEFBUTTON2 makes No (Keep data) the default button (and safe in silent uninstall).
  IfFileExists "$0\*.*" 0 _clipper_check_default
    MessageBox MB_YESNO|MB_ICONEXCLAMATION|MB_DEFBUTTON2 \
      "ClipperHelper stores data in a custom folder outside the default location:$\r$\n$\r$\n$0$\r$\n$\r$\nDo you want to PERMANENTLY DELETE this custom data folder (models, projects, clips, and settings)?$\r$\nClick No to KEEP your data (recommended)." \
      /SD IDNO IDYES _clipper_delete_custom IDNO _clipper_check_default
  _clipper_delete_custom:
    RMDir /r "$0"

  _clipper_check_default:
  IfFileExists "$LOCALAPPDATA\ClipperHelper\*.*" 0 _clipper_uninst_done
    MessageBox MB_YESNO|MB_ICONQUESTION|MB_DEFBUTTON2 \
      "Do you also want to delete ClipperHelper's default data folder?$\r$\n$\r$\n$LOCALAPPDATA\ClipperHelper$\r$\n$\r$\n(Downloaded components, settings, bootstrap.json, and logs)$\r$\nClick No to KEEP your data (default)." \
      /SD IDNO IDYES _clipper_delete_default IDNO _clipper_uninst_done
  _clipper_delete_default:
    RMDir /r "$LOCALAPPDATA\ClipperHelper"

  _clipper_uninst_done:
  Pop $7
  Pop $6
  Pop $5
  Pop $4
  Pop $2
  Pop $1
  Pop $0
!macroend
