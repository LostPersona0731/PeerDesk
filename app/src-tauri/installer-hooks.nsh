; Extra steps for the Tauri NSIS installer (bundle.windows.nsis.installerHooks).

; "Start with Windows" (see src/autostart.rs): the command under Run, and the
; on/off switch Task Manager keeps under StartupApproved\Run.
!define PD_RUN_KEY "Software\Microsoft\Windows\CurrentVersion\Run"
!define PD_SWITCH_KEY "Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run"

; Register the entry once, switched off, so it is listed in Task Manager from
; the start. Reinstalls and updates keep the user's switch and only point the
; command at this install.
!macro NSIS_HOOK_POSTINSTALL
  Push $0
  ReadRegStr $0 HKCU "${PD_RUN_KEY}" "PeerDesk"
  ${If} $0 == ""
    WriteRegBin HKCU "${PD_SWITCH_KEY}" "PeerDesk" 030000000000000000000000
  ${EndIf}
  WriteRegStr HKCU "${PD_RUN_KEY}" "PeerDesk" '"$INSTDIR\${MAINBINARYNAME}.exe" --autostart'
  Pop $0
!macroend

; Uninstall: drop both values so nothing points at a deleted program.
; Updates run the uninstaller with /UPDATE and keep them.
!macro NSIS_HOOK_PREUNINSTALL
  ${If} $UpdateMode <> 1
    DeleteRegValue HKCU "${PD_RUN_KEY}" "PeerDesk"
    DeleteRegValue HKCU "${PD_SWITCH_KEY}" "PeerDesk"
    ; Full access (see src/admin.rs): its helper sits in Program Files, so
    ; Windows asks before it goes.
    ${If} ${FileExists} "$PROGRAMFILES64\PeerDesk Admin\*.txt"
      ExecShellWait "runas" "$INSTDIR\${MAINBINARYNAME}.exe" "--admin-remove" SW_HIDE
    ${EndIf}
  ${EndIf}
!macroend
