Unicode true
Name "VPN Client Native Shell"
OutFile "${OUT}"
RequestExecutionLevel admin
SilentInstall silent
AutoCloseWindow true
Section
  SetOutPath "$EXEDIR"
  Exec '"$EXEDIR\VPNClient.exe"'
SectionEnd
