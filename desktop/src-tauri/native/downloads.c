#define COBJMACROS
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <shobjidl.h>
#include <stdint.h>
#include <string.h>
#include <wchar.h>

// ReOpenFile(existingHandle) does not check the name. Verify the independently
// opened, non-delete-sharing path handle before writing the Internet Zone ADS.
int32_t connect_same_download(HANDLE original, HANDLE named) {
    BY_HANDLE_FILE_INFORMATION a, b;
    return GetFileInformationByHandle(original, &a) &&
           GetFileInformationByHandle(named, &b) &&
           !(b.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT) &&
           a.nNumberOfLinks == 1 && b.nNumberOfLinks == 1 &&
           a.dwVolumeSerialNumber == b.dwVolumeSerialNumber &&
           a.nFileIndexHigh == b.nFileIndexHigh && a.nFileIndexLow == b.nFileIndexLow;
}

// Called on a dedicated STA. A missing suggestion requests a folder.
// The path is returned only to the native caller. No COM pointer escapes.
int32_t connect_pick_download(HWND owner, const WCHAR *suggestion, WCHAR *out, uint32_t capacity) {
    if (!IsWindow(owner) || !out || !capacity) return -1;
    HRESULT hr = CoInitializeEx(NULL, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
    if (FAILED(hr)) return -1;

    IFileDialog *dialog = NULL;
    IShellItem *selection = NULL;
    PWSTR path = NULL;
    int32_t result = -1;
    hr = CoCreateInstance(suggestion ? &CLSID_FileSaveDialog : &CLSID_FileOpenDialog,
                          NULL, CLSCTX_INPROC_SERVER, &IID_IFileDialog, (void **)&dialog);
    FILEOPENDIALOGOPTIONS flags = 0;
    if (SUCCEEDED(hr)) hr = IFileDialog_GetOptions(dialog, &flags);
    if (SUCCEEDED(hr)) {
        flags |= FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST | FOS_NOCHANGEDIR |
                 FOS_NODEREFERENCELINKS | FOS_DONTADDTORECENT | FOS_NOTESTFILECREATE;
        // The transfer always picks a free sibling. Never offer overwrite.
        flags &= ~FOS_OVERWRITEPROMPT;
        if (!suggestion) flags |= FOS_PICKFOLDERS;
        hr = IFileDialog_SetOptions(dialog, flags);
    }
    if (SUCCEEDED(hr) && suggestion) hr = IFileDialog_SetFileName(dialog, suggestion);
    if (SUCCEEDED(hr)) hr = IFileDialog_Show(dialog, owner);
    if (hr == HRESULT_FROM_WIN32(ERROR_CANCELLED)) result = 0;
    if (SUCCEEDED(hr)) hr = IFileDialog_GetResult(dialog, &selection);
    if (SUCCEEDED(hr)) hr = IShellItem_GetDisplayName(selection, SIGDN_FILESYSPATH, &path);
    if (SUCCEEDED(hr) && path) {
        size_t length = wcslen(path);
        if (length && length < capacity) {
            memcpy(out, path, (length + 1) * sizeof(WCHAR));
            result = 1;
        }
    }
    CoTaskMemFree(path);
    if (selection) IShellItem_Release(selection);
    if (dialog) IFileDialog_Release(dialog);
    CoUninitialize();
    return result;
}
