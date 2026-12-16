; Removes the Start with Windows task (see src/startup.rs) with the app.
!macro NSIS_HOOK_PREUNINSTALL
  nsExec::Exec '"$SYSDIR\schtasks.exe" /Delete /TN "Vocalis" /F'
!macroend
