; Extra steps for the Tauri NSIS installer (bundle.windows.nsis.installerHooks).

; Uninstall: drop the "start with Windows" entry so it does not point at a
; deleted program. Updates run the uninstaller with /UPDATE and keep it.
!macro NSIS_HOOK_PREUNINSTALL
  ${If} $UpdateMode <> 1
    DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "PeerDesk"
  ${EndIf}
!macroend
