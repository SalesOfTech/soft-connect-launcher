; CI fixture only. Compile separately from the product template. This wizard
; has one progress page and never writes an installer, registration or shortcut.
Unicode true
RequestExecutionLevel user
Name "Connect wizard check"
OutFile "${SMOKE_OUTPUT}"
AutoCloseWindow true
!include "MUI2.nsh"
!addplugindir /x86-unicode "${SMOKE_INPUT}"
Var WizardCase

!define MUI_PAGE_CUSTOMFUNCTION_PRE SmokeStart
!define MUI_PAGE_CUSTOMFUNCTION_SHOW SmokeTrack
!define MUI_PAGE_CUSTOMFUNCTION_LEAVE SmokeFinish
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"

Function .onInit
  ; Unique success codes prevent an early, otherwise clean exit from passing.
  SetErrorLevel 80
  IfSilent refuse
  ReadEnvStr $0 "GITHUB_ACTIONS"
  StrCmp $0 "true" 0 refuse
  ReadEnvStr $0 "RUNNER_ENVIRONMENT"
  StrCmp $0 "github-hosted" 0 refuse
  ReadEnvStr $0 "GITHUB_REPOSITORY"
  StrCmp $0 "SalesOfTech/soft-connect-launcher" 0 refuse
  ReadEnvStr $WizardCase "CONNECT_WIZARD_CASE"
  StrCmp $WizardCase "install" ready
  StrCmp $WizardCase "remove" ready
  StrCmp $WizardCase "cancel" ready
  StrCmp $WizardCase "native" ready
  refuse:
    Quit
  ready:
FunctionEnd

Function SmokeStart
  InitPluginsDir
  ClearErrors
  File "/oname=$PLUGINSDIR\connect-setup-test.exe" "${SMOKE_INPUT}\connect-setup-test.exe"
  IfErrors failed
  StrCmp $WizardCase "remove" remove
    Wizard::Start /NOUNLOAD "install" "1049"
    Goto result
  remove:
    Wizard::Start /NOUNLOAD "remove" "1033"
  result:
    StrCpy $0 ""
    Pop $0
    StrCmp $WizardCase "cancel" early
    StrCmp $WizardCase "native" early
    StrCmp $0 "proceed" ready failed
  early:
    StrCmp $0 $WizardCase 0 failed
    Wizard::Stop /NOUNLOAD
    SetErrorLevel 43
    StrCmp $WizardCase "cancel" 0 +2
      Quit
    SetErrorLevel 44
    Quit
  failed:
    Wizard::Stop /NOUNLOAD
    SetErrorLevel 81
    Quit
  ready:
FunctionEnd

Function SmokeTrack
  Wizard::Track /NOUNLOAD "$mui.InstFilesPage.ProgressBar"
FunctionEnd

Section
  ; Keep native progress in flight over several 150 ms poll intervals.
  DetailPrint "Preparing"
  Sleep 350
  DetailPrint "Working"
  Sleep 350
  DetailPrint "Checking"
  Sleep 350
  DetailPrint "Finishing"
  Sleep 350
SectionEnd

Function SmokeFinish
  Wizard::Finish /NOUNLOAD
  StrCpy $0 ""
  Pop $0
  Wizard::Stop /NOUNLOAD
  StrCmp $0 "close" closed
    SetErrorLevel 82
    IntCmp $0 83 diagnostic failed diagnostic
  diagnostic:
    IntCmp $0 99 confirmed confirmed failed
  confirmed:
    SetErrorLevel $0
  failed:
    Quit
  closed:
    SetErrorLevel 41
    StrCmp $WizardCase "remove" 0 +2
      SetErrorLevel 42
FunctionEnd
