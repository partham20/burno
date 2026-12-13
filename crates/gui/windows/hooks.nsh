; BurnO NSIS installer hooks (Tauri 2 `bundle.windows.nsis.installerHooks`).
; The Explorer entries live under HKCU\Software\Classes and are written by the app itself, so the
; installer and the portable build share one implementation (crates/gui/src/shell.rs).

!macro NSIS_HOOK_POSTINSTALL
  ExecWait '"$INSTDIR\burno-gui.exe" --register-explorer'
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  ExecWait '"$INSTDIR\burno-gui.exe" --unregister-explorer'
!macroend
