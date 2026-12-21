; Loaded by Tauri after MUI2.nsh and before its first welcome page. Do not
; override Tauri sections, the WebView2 bootstrapper or any registry actions.
!define MUI_CUSTOMFUNCTION_GUIINIT ConnectPrompt
!define MUI_CUSTOMFUNCTION_UNGUIINIT un.ConnectPrompt
!define MUI_PAGE_CUSTOMFUNCTION_SHOW ConnectWelcome
Var ConnectContinue

!macro ConnectPromptBody PREFIX ACTION
  ; Silent, passive, repair/update and ALL other command-line invocations
  ; retain the upstream installer. Never run the web prompt elevated.
  IfSilent done
  Push $0
  Push $1
  ${${PREFIX}GetParameters} $0
  StrCmp $0 "" 0 native
  UserInfo::GetAccountType
  Pop $0
  StrCmp $0 "User" 0 native
  InitPluginsDir
  ClearErrors
  File "/oname=$PLUGINSDIR\connect-setup-prompt.exe" "${TAURIDIR}\target\connect-prompt\x86_64-pc-windows-msvc\release\connect-setup-prompt.exe"
  IfErrors native
  StrCpy $1 ""
  ExecWait '"$PLUGINSDIR\connect-setup-prompt.exe" --${ACTION} $LANGUAGE' $1
  IfErrors native
  ; Only an explicit Cancel/close cancels the setup. All startup errors,
  ; exits due to a missing runtime, and unexpected codes use native pages.
  StrCmp $1 "11" cancel
  StrCmp $1 "10" 0 native
  StrCpy $ConnectContinue "1"
  Goto native
  cancel:
    SetErrorLevel 1
    Quit
  native:
    ClearErrors
    Pop $1
    Pop $0
  done:
!macroend

Function ConnectPrompt
  !insertmacro ConnectPromptBody "" "install"
FunctionEnd

Function un.ConnectPrompt
  !insertmacro ConnectPromptBody "un." "remove"
FunctionEnd

; Acknowledge only the install welcome page, once. Never skip the native
; uninstall confirmation, maintenance choices, directory, errors or finish.
Function ConnectWelcome
  StrCmp $ConnectContinue "1" 0 done
  StrCpy $ConnectContinue ""
  System::Call 'user32::PostMessageW(p $HWNDPARENT, i ${WM_COMMAND}, p 1, p 0) i'
  done:
FunctionEnd
