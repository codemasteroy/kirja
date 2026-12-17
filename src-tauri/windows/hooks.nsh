; Tauri registers .kirja files with the app icon; use the document icon instead.
; The class name is `fileAssociations[0].name` in tauri.conf.json. Tauri removes the
; whole class on uninstall, so no uninstall hook is needed.
!macro NSIS_HOOK_POSTINSTALL
  WriteRegStr SHCTX "Software\Classes\Kirja-kirjanpito\DefaultIcon" "" "$\"$INSTDIR\document.ico$\",0"
  !insertmacro UPDATEFILEASSOC
!macroend
