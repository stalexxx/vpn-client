Unicode true
Name "VPN Client"
Icon "${ICON}"
OutFile "${OUT}"
RequestExecutionLevel admin
SilentInstall silent
AutoCloseWindow true
Section
  SetOutPath "$EXEDIR"
  Exec '"$EXEDIR\VPNClient.exe"'
SectionEnd
