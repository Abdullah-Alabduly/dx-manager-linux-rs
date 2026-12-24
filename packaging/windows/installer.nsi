!include "MUI2.nsh"

!ifndef APP_VERSION
  !define APP_VERSION "4.0.0"
!endif
!ifndef STAGE_DIR
  !define STAGE_DIR "..\..\dist\win-stage"
!endif
!ifndef OUT_FILE
  !define OUT_FILE "..\..\dist\dx-manager-windows-4.0.0-x86_64-setup.exe"
!endif

Name "DX Manager ${APP_VERSION}"
OutFile "${OUT_FILE}"
InstallDir "$PROGRAMFILES64\DX Manager"
InstallDirRegKey HKLM "Software\DX Manager" "Install_Dir"
RequestExecutionLevel admin
Unicode True
SetCompressor /SOLID lzma

!define MUI_ABORTWARNING
!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!define MUI_FINISHPAGE_RUN "$INSTDIR\dx-manager.exe"
!insertmacro MUI_PAGE_FINISH

!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"

Section "DX Manager (Required)" SecMain
  SectionIn RO
  SetOutPath "$INSTDIR"
  File /r "${STAGE_DIR}\*.*"

  WriteRegStr HKLM "Software\DX Manager" "Install_Dir" "$INSTDIR"
  WriteRegStr HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\DXManager" "DisplayName" "DX Manager ${APP_VERSION}"
  WriteRegStr HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\DXManager" "UninstallString" '"$INSTDIR\Uninstall.exe"'
  WriteRegStr HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\DXManager" "DisplayVersion" "${APP_VERSION}"
  WriteRegStr HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\DXManager" "Publisher" "Abdullah-Alabduly"
  WriteRegDWORD HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\DXManager" "NoModify" 1
  WriteRegDWORD HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\DXManager" "NoRepair" 1
  WriteUninstaller "$INSTDIR\Uninstall.exe"

  CreateDirectory "$SMPROGRAMS\DX Manager"
  CreateShortcut "$SMPROGRAMS\DX Manager\DX Manager.lnk" "$INSTDIR\dx-manager.exe"
  CreateShortcut "$SMPROGRAMS\DX Manager\Uninstall DX Manager.lnk" "$INSTDIR\Uninstall.exe"
  CreateShortcut "$DESKTOP\DX Manager.lnk" "$INSTDIR\dx-manager.exe"
SectionEnd

Section "Uninstall"
  Delete "$DESKTOP\DX Manager.lnk"
  RMDir /r "$SMPROGRAMS\DX Manager"
  RMDir /r "$INSTDIR"
  DeleteRegKey HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\DXManager"
  DeleteRegKey HKLM "Software\DX Manager"
SectionEnd
