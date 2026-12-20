; Removes the "Send with One Drop" Explorer menu entries that the app adds
; for the current user (src/explorer.rs).
!macro NSIS_HOOK_POSTUNINSTALL
  DeleteRegKey HKCU "Software\Classes\*\shell\OneDrop"
  DeleteRegKey HKCU "Software\Classes\Directory\shell\OneDrop"
!macroend
