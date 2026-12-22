; Tauri includes this before declaring the product, installer flags and pages.
; Expand ConnectCallbacks after the corresponding InstFiles declaration.
!addplugindir /x86-unicode "${TAURIDIR}\target\connect-prompt\wizard"

Var ConnectWizard
Var ConnectCheck
Var ConnectNext
Var ConnectInstalledVersion

; A shortcut can be absent by choice, or survive an update without its
; AppUserModelID. Register the unpackaged sender independently of shortcuts.
!macro NSIS_HOOK_POSTINSTALL
  SetOutPath "$INSTDIR"
  File "/oname=soft-connect-notification.png" "${TAURIDIR}\icons\128x128.png"
  WriteRegExpandStr HKCU "Software\Classes\AppUserModelId\${BUNDLEID}" "DisplayName" "${PRODUCTNAME}"
  WriteRegExpandStr HKCU "Software\Classes\AppUserModelId\${BUNDLEID}" "IconUri" "$INSTDIR\soft-connect-notification.png"
  WriteRegDWORD HKCU "Software\Classes\AppUserModelId\${BUNDLEID}" "ShowInSettings" 1

  ; Tauri's shortcut migration only repairs the target. Restore the ID on
  ; existing links to this executable, without recreating a removed link.
  !insertmacro ConnectRepairShortcut "$SMPROGRAMS\${PRODUCTNAME}.lnk"
  !if "${STARTMENUFOLDER}" != ""
    !insertmacro ConnectRepairShortcut "$SMPROGRAMS\$AppStartMenuFolder\${PRODUCTNAME}.lnk"
  !endif
  !insertmacro ConnectRepairShortcut "$DESKTOP\${PRODUCTNAME}.lnk"
!macroend

!macro ConnectRepairShortcut LINK
  ${If} ${FileExists} "${LINK}"
    !insertmacro IsShortcutTarget "${LINK}" "$INSTDIR\${MAINBINARYNAME}.exe"
    Pop $ShortcutTargetMatches
    ${If} $ShortcutTargetMatches = 1
      !insertmacro SetLnkAppUserModelId "${LINK}"
    ${EndIf}
  ${EndIf}
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  ; Tauri removes the uninstall key before POSTUNINSTALL runs.
  ReadRegStr $ConnectInstalledVersion HKCU "${UNINSTKEY}" "DisplayVersion"
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
  ${If} $UpdateMode <> 1
  ${AndIf} $ConnectInstalledVersion == "${VERSION}"
    ReadRegStr $ConnectCheck HKCU "Software\Classes\AppUserModelId\${BUNDLEID}" "IconUri"
    ${If} $ConnectCheck == "$INSTDIR\soft-connect-notification.png"
      DeleteRegValue HKCU "Software\Classes\AppUserModelId\${BUNDLEID}" "DisplayName"
      DeleteRegValue HKCU "Software\Classes\AppUserModelId\${BUNDLEID}" "IconUri"
      DeleteRegValue HKCU "Software\Classes\AppUserModelId\${BUNDLEID}" "ShowInSettings"
      DeleteRegKey /ifempty HKCU "Software\Classes\AppUserModelId\${BUNDLEID}"
    ${EndIf}
    Delete "$INSTDIR\soft-connect-notification.png"
    RMDir "$INSTDIR"
  ${EndIf}
!macroend

!macro NSIS_HOOK_PREFINISHPAGE
  !undef MUI_PAGE_CUSTOMFUNCTION_PRE
  !define MUI_PAGE_CUSTOMFUNCTION_PRE ConnectFinishPre
!macroend

!macro ConnectInteractive
  !if "${INSTALLMODE}" != "currentUser"
    Return
  !endif
  IfSilent native
  StrCmp $InstallerArgs "" 0 native
  StrCmp $PassiveMode 1 native
  StrCmp $UpdateMode 1 native
  UserInfo::GetAccountType
  Pop $ConnectCheck
  StrCmp $ConnectCheck "User" 0 native
!macroend

; Run in the page callback on the NSIS UI thread. The helper is deliberately
; extracted next to Wizard.dll for both installation and removal.
!macro ConnectStart ACTION
  ClearErrors
  InitPluginsDir
  File "/oname=$PLUGINSDIR\connect-setup-prompt.exe" "${TAURIDIR}\target\connect-prompt\x86_64-pc-windows-msvc\release\connect-setup-prompt.exe"
  IfErrors native
  Wizard::Start /NOUNLOAD "${ACTION}" "$LANGUAGE"
  Pop $ConnectCheck
  IfErrors stop
  StrCmp $ConnectCheck "cancel" cancel
  StrCmp $ConnectCheck "proceed" accepted
  stop:
    Wizard::Stop /NOUNLOAD
    Goto native
  cancel:
    Wizard::Stop /NOUNLOAD
    SetErrorLevel 1
    Quit
  accepted:
    StrCpy $ConnectWizard "active"
!macroend

!macro ConnectCallbacks PREFIX
!if "${PREFIX}" == ""
  Function ConnectCheckClean
    IfFileExists "$INSTDIR" existing
    ReadRegStr $ConnectCheck SHCTX "${MANUPRODUCTKEY}" ""
    ; A previous removal can retain only the user's default directory.
    ; A different path must continue through the standard wizard.
    StrCmp $ConnectCheck "" +2
    StrCmp $ConnectCheck "$INSTDIR" 0 existing
    ReadRegStr $ConnectCheck SHCTX "${UNINSTKEY}" ""
    StrCmp $ConnectCheck "" 0 existing
    ReadRegStr $ConnectCheck SHCTX "${UNINSTKEY}" "UninstallString"
    StrCmp $ConnectCheck "" 0 existing
    ReadRegStr $ConnectCheck HKLM "${UNINSTKEY}" "UninstallString"
    StrCmp $ConnectCheck "" 0 existing
    Call FindWixInstall
    StrCmp $WixSearchResult "" 0 existing
    ClearErrors
    StrCpy $ConnectCheck "clean"
    Return
    existing:
      StrCpy $ConnectCheck "existing"
  FunctionEnd

  Function ConnectWelcome
    Call SkipIfPassive
    ; A trip back from Advanced always stays in the native wizard.
    StrCmp $ConnectWizard "" 0 native
    StrCpy $ConnectWizard "native"
    !if "${LICENSE}" != ""
      Return
    !endif
    !if "${STARTMENUFOLDER}" != ""
      Return
    !endif
    ; NSIS strips /D= from the argument string before .onInit.
    StrCmp $CmdLineInstallDir "" 0 native
    StrCmp $INSTDIR "$LOCALAPPDATA\${PRODUCTNAME}" 0 native
    !insertmacro ConnectInteractive
    Call ConnectCheckClean
    StrCmp $ConnectCheck "clean" 0 native

    !insertmacro ConnectStart "install"
    ; A second installer may have finished while the user was deciding.
    Call ConnectCheckClean
    StrCmp $ConnectCheck "clean" acceptedClean
    Call ConnectStop
    Return
    acceptedClean:
    ; Only skip Welcome. PageReinstall still runs its own detection.
    Abort
    native:
      ClearErrors
  FunctionEnd

  Function ConnectDirectory
    StrCmp $ConnectWizard "active" 0 done
    ; Keep native directory validation, disk-space checks and the normal
    ; Next action. A disabled button must remain visible for correction.
    StrCmp $INSTDIR "$LOCALAPPDATA\${PRODUCTNAME}" 0 fallback
    GetInstDirError $ConnectCheck
    StrCmp $ConnectCheck 0 0 fallback
    GetDlgItem $ConnectNext $HWNDPARENT 1
    System::Call 'user32::IsWindowEnabled(p $ConnectNext) i .s'
    Pop $ConnectCheck
    StrCmp $ConnectCheck 1 0 fallback
    System::Call 'user32::PostMessageW(p $HWNDPARENT, i ${WM_COMMAND}, p 1, p 0) i .s'
    Pop $ConnectCheck
    StrCmp $ConnectCheck 1 done
    fallback:
      Call ConnectStop
    done:
  FunctionEnd

  Function ConnectFinishPre
    Call SkipIfPassive
    StrCmp $ConnectWizard "finished" 0 done
    Abort
    done:
  FunctionEnd
!else
  Function un.ConnectConfirm
    Call un.SkipIfPassive
    StrCmp $DeleteAppDataCheckboxState 1 native
    !insertmacro ConnectInteractive
    ; PageLeaveReinstall runs the original uninstall.exe in place with
    ; _?= (removed by NSIS). A normal removal runs a temporary copy.
    ClearErrors
    GetFullPathName $ConnectNext "$INSTDIR\uninstall.exe"
    IfErrors native
    StrCmp $EXEPATH $ConnectNext native
    ReadRegStr $ConnectCheck SHCTX "${UNINSTKEY}" "UninstallString"
    StrCmp $ConnectCheck '"$ConnectNext"' 0 native
    !insertmacro ConnectStart "remove"
    StrCpy $DeleteAppDataCheckboxState 0
    Abort
    native:
      ; The standard page and its original checkbox callbacks handle
      ; advanced removal, including /DELETEAPPDATA.
      ClearErrors
  FunctionEnd
!endif

  Function ${PREFIX}ConnectStop
    StrCpy $ConnectWizard "native"
    Wizard::Stop /NOUNLOAD
    ClearErrors
  FunctionEnd

  ; Quit bypasses the InstFiles LEAVE callback.
  !if "${PREFIX}" == ""
    Function .onGUIEnd
  !else
    Function un.onGUIEnd
  !endif
    StrCmp $ConnectWizard "active" 0 done
    Call ${PREFIX}ConnectStop
    done:
  FunctionEnd

  Function ${PREFIX}ConnectTrack
    StrCmp $ConnectWizard "active" 0 done
    ClearErrors
    Wizard::Track /NOUNLOAD "$mui.InstFilesPage.ProgressBar"
    IfErrors 0 done
    Call ${PREFIX}ConnectStop
    done:
  FunctionEnd

  Function ${PREFIX}ConnectFinish
    StrCmp $ConnectWizard "active" 0 done
    ; InstFiles LEAVE runs even on Abort. Keep errors, restart prompts and
    ; incomplete operations on the original MUI pages with their details.
    IfAbort fallback
    IfRebootFlag fallback
    !if "${PREFIX}" == ""
      IfFileExists "$INSTDIR\${MAINBINARYNAME}.exe" 0 fallback
      IfFileExists "$INSTDIR\uninstall.exe" 0 fallback
      ReadRegStr $ConnectCheck SHCTX "${UNINSTKEY}" "UninstallString"
      StrCmp $ConnectCheck '"$INSTDIR\uninstall.exe"' 0 fallback
    !else
      IfFileExists "$INSTDIR\${MAINBINARYNAME}.exe" fallback
      IfFileExists "$INSTDIR\uninstall.exe" fallback
      ReadRegStr $ConnectCheck SHCTX "${UNINSTKEY}" "UninstallString"
      StrCmp $ConnectCheck "" 0 fallback
    !endif
    ClearErrors
    Wizard::Finish /NOUNLOAD
    Pop $ConnectCheck
    IfErrors fallback
    StrCmp $ConnectCheck "close" handled
    !if "${PREFIX}" == ""
      StrCmp $ConnectCheck "launch" 0 fallback
      Call RunMainBinary
    !else
      Goto fallback
    !endif
    handled:
      StrCpy $ConnectWizard "finished"
      SetAutoClose true
      Return
    fallback:
      Call ${PREFIX}ConnectStop
    done:
  FunctionEnd
!macroend
