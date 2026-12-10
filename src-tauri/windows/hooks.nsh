!macro NSIS_HOOK_POSTINSTALL
  ; Notify the Windows Shell after an install or in-place upgrade so Desktop,
  ; Start Menu, and Taskbar shortcuts pick up updated executable icons instead
  ; of displaying stale entries from the Explorer icon cache.
  ; SHCNE_UPDATEITEM = 0x00002000, SHCNF_PATHW = 0x0005
  System::Call 'shell32::SHChangeNotify(i 0x00002000, i 0x0005, w "$INSTDIR\${MAINBINARYNAME}.exe", p 0)'
  ; SHCNE_ASSOCCHANGED = 0x08000000, SHCNF_IDLIST | SHCNF_FLUSH = 0x1000
  System::Call 'shell32::SHChangeNotify(i 0x08000000, i 0x1000, p 0, p 0)'
!macroend
