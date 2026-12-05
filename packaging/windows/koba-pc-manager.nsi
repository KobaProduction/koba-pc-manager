Unicode true
RequestExecutionLevel admin
SetCompressor zlib
SetOverwrite on
Name "Koba PC Manager"
OutFile "${SETUP_OUTPUT}"
InstallDir "$PROGRAMFILES64\Koba Production\Redmibook Manager"
VIProductVersion "${VERSION}.0"
VIAddVersionKey /LANG=1033 "ProductName" "Koba PC Manager"
VIAddVersionKey /LANG=1033 "CompanyName" "Koba Production"
VIAddVersionKey /LANG=1033 "FileDescription" "Koba PC Manager Setup"
VIAddVersionKey /LANG=1033 "FileVersion" "${VERSION}"
VIAddVersionKey /LANG=1033 "LegalCopyright" "Copyright (c) Koba Production"

!include "MUI2.nsh"
!define MUI_ICON "${SOURCE}\assets\app-icon.ico"
!define MUI_UNICON "${SOURCE}\assets\app-icon.ico"
!define MUI_ABORTWARNING
!define MUI_FINISHPAGE_TEXT "$(Ready)"
!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_LICENSE "${SOURCE}\LICENSE"
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"
!insertmacro MUI_LANGUAGE "Russian"

LangString InstallRuntime ${LANG_ENGLISH} "Installing Manager, tray, background session and the Windows machine service"
LangString InstallRuntime ${LANG_RUSSIAN} "Установка менеджера, значка в трее, фоновой сессии и службы Windows"
LangString InstallError ${LANG_ENGLISH} "Koba PC Manager setup could not complete. See the installation details."
LangString InstallError ${LANG_RUSSIAN} "Не удалось завершить установку Koba PC Manager. Подробности указаны в журнале установки."
LangString BusyError ${LANG_ENGLISH} "Koba PC Manager setup is already running."
LangString BusyError ${LANG_RUSSIAN} "Установка Koba PC Manager уже запущена."
LangString Ready ${LANG_ENGLISH} "Complete. Koba PC Manager is available from the Start menu."
LangString Ready ${LANG_RUSSIAN} "Готово. Koba PC Manager доступен в меню «Пуск»."

!define UNINSTALL_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\Redmibook Manager"
!define SESSION_RUN "KobaProduction.RedmibookManager.Session"
!define HELPER "Koba PC Manager Maintenance.exe"

Var MaintenanceMutex
Var Stage

!macro AcquireLock
    SetRegView 64
    SetShellVarContext all
    StrCpy $INSTDIR "$PROGRAMFILES64\Koba Production\Redmibook Manager"
    System::Call 'kernel32::CreateMutexW(p 0, i 0, w "Global\KobaProduction.RedmibookManager.Maintenance") p .r0 ?e'
    Pop $1
    StrCmp $0 0 busy
    StrCmp $1 183 busy ready
busy:
    MessageBox MB_OK|MB_ICONSTOP "$(BusyError)" /SD IDOK
    SetErrorLevel 2
    Abort
ready:
    StrCpy $MaintenanceMutex $0
!macroend

!macro CreateStage
    ClearErrors
    CreateDirectory "$INSTDIR"
    IfErrors failed
    System::Call 'kernel32::GetCurrentProcessId() i .r0'
    System::Call 'kernel32::GetTickCount64() l .r1'
    StrCpy $Stage "$INSTDIR\.setup-$0-$1"
    System::Call 'kernel32::CreateDirectoryW(w "$Stage", p 0) i .r0'
    StrCmp $0 0 failed
!macroend

Function .onInit
    !insertmacro AcquireLock
FunctionEnd

Function un.onInit
    !insertmacro AcquireLock
FunctionEnd

Section "Koba PC Manager"
    DetailPrint "$(InstallRuntime)"
    !insertmacro CreateStage
    SetOutPath "$Stage"
    File "${STAGE}\bin\${HELPER}"
    SetOutPath "$Stage\bin"
    File "${STAGE}\bin\*.*"
    IfErrors failed
    SetOutPath "$INSTDIR"
    nsExec::ExecToLog '"$Stage\${HELPER}" --install'
    Pop $0
    StrCmp $0 "0" 0 failed
    Delete "$Stage\${HELPER}"
    RMDir "$Stage"
    File "${SOURCE}\LICENSE"
    File "${STAGE}\third-party-notices.txt"
    WriteUninstaller "$INSTDIR\Uninstall.exe"
    WriteRegStr HKLM "${UNINSTALL_KEY}" "DisplayName" "Koba PC Manager"
    WriteRegStr HKLM "${UNINSTALL_KEY}" "DisplayVersion" "${VERSION}"
    WriteRegStr HKLM "${UNINSTALL_KEY}" "Publisher" "Koba Production"
    WriteRegStr HKLM "${UNINSTALL_KEY}" "InstallLocation" "$INSTDIR"
    WriteRegStr HKLM "${UNINSTALL_KEY}" "DisplayIcon" "$INSTDIR\bin\koba-manager.exe"
    WriteRegStr HKLM "${UNINSTALL_KEY}" "UninstallString" '"$INSTDIR\Uninstall.exe"'
    WriteRegDWORD HKLM "${UNINSTALL_KEY}" "NoModify" 1
    WriteRegDWORD HKLM "${UNINSTALL_KEY}" "NoRepair" 1
    WriteRegStr HKLM "Software\Koba Production\Redmibook Manager" "" "$INSTDIR"
    DeleteRegValue HKLM "Software\Microsoft\Windows\CurrentVersion\Run" "${SESSION_RUN}"
    CreateDirectory "$SMPROGRAMS\Koba PC Manager"
    CreateShortcut "$SMPROGRAMS\Koba PC Manager\Koba PC Manager.lnk" "$INSTDIR\bin\koba-manager.exe"
    DetailPrint "$(Ready)"
    Goto done
failed:
    MessageBox MB_OK|MB_ICONSTOP "$(InstallError)" /SD IDOK
    SetErrorLevel 3
    Abort
done:
SectionEnd

Section "Uninstall"
    !insertmacro CreateStage
    CopyFiles /SILENT "$INSTDIR\bin\${HELPER}" "$Stage"
    IfErrors failed
    SetOutPath "$INSTDIR"
    nsExec::ExecToLog '"$Stage\${HELPER}" --uninstall'
    Pop $0
    StrCmp $0 "0" 0 failed
    Delete "$Stage\${HELPER}"
    RMDir "$Stage"
    Delete "$INSTDIR\LICENSE"
    Delete "$INSTDIR\third-party-notices.txt"
    Delete "$INSTDIR\Uninstall.exe"
    Delete "$SMPROGRAMS\Koba PC Manager\Koba PC Manager.lnk"
    Delete "$SMPROGRAMS\Koba PC Manager\Uninstall.lnk"
    RMDir "$SMPROGRAMS\Koba PC Manager"
    DeleteRegKey HKLM "${UNINSTALL_KEY}"
    DeleteRegKey HKLM "Software\Koba Production\Redmibook Manager"
    DeleteRegValue HKLM "Software\Microsoft\Windows\CurrentVersion\Run" "${SESSION_RUN}"
    SetOutPath "$PROGRAMFILES64"
    RMDir "$INSTDIR"
    Goto done
failed:
    MessageBox MB_OK|MB_ICONSTOP "$(InstallError)" /SD IDOK
    SetErrorLevel 3
    Abort
done:
SectionEnd
