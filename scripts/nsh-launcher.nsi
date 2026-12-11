Unicode true
Name "VPN Client"
OutFile "${OUT}"
RequestExecutionLevel admin
SilentInstall silent
AutoCloseWindow true
Section
  SetOutPath "$EXEDIR"
  Exec '"$EXEDIR\VPNClient.exe"'
SectionEnd
