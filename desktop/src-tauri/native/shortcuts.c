#define COBJMACROS
#define WIN32_LEAN_AND_MEAN
#define UNICODE
#define _UNICODE
#include <windows.h>
#include <objbase.h>
#include <shobjidl.h>
#include <objectarray.h>
#include <propsys.h>
#include <propkey.h>

static const WCHAR app_id[] = L"tech.salesof.connect";
static const WCHAR *const actions[] = {
    L"--connect-section=chats", L"--connect-section=voice",
    L"--connect-section=tickets", L"--connect-section=tasks"
};

void connect_shortcuts_prepare(void) {
    SetCurrentProcessExplicitAppUserModelID(app_id);
}

static HRESULT add_task(IObjectCollection *tasks, LPCWSTR path, LPCWSTR args, LPCWSTR title) {
    IShellLinkW *link = NULL;
    IPropertyStore *properties = NULL;
    PROPVARIANT value = {0};
    HRESULT hr = CoCreateInstance(&CLSID_ShellLink, NULL, CLSCTX_INPROC_SERVER,
                                  &IID_IShellLinkW, (void **)&link);
    if (FAILED(hr)) return hr;
    hr = IShellLinkW_SetPath(link, path);
    if (SUCCEEDED(hr)) hr = IShellLinkW_SetArguments(link, args);
    if (SUCCEEDED(hr)) hr = IShellLinkW_SetIconLocation(link, path, 0);
    if (SUCCEEDED(hr)) hr = IShellLinkW_QueryInterface(link, &IID_IPropertyStore, (void **)&properties);
    if (SUCCEEDED(hr)) {
        // SetValue copies the string. The caller retains the UTF-16 allocation.
        value.vt = VT_LPWSTR;
        value.pwszVal = (LPWSTR)title;
        hr = IPropertyStore_SetValue(properties, &PKEY_Title, &value);
        if (SUCCEEDED(hr)) hr = IPropertyStore_Commit(properties);
        IPropertyStore_Release(properties);
    }
    if (SUCCEEDED(hr)) hr = IObjectCollection_AddObject(tasks, (IUnknown *)link);
    IShellLinkW_Release(link);
    return hr;
}

void connect_shortcuts_windows(const WCHAR *const labels[4]) {
    WCHAR path[32768];
    ICustomDestinationList *list = NULL;
    IObjectArray *removed = NULL, *items = NULL;
    IObjectCollection *tasks = NULL;
    UINT slots = 0, i;
    HRESULT hr;
    DWORD length = GetModuleFileNameW(NULL, path, ARRAYSIZE(path));
    if (!length || length >= ARRAYSIZE(path)) return;
    if (FAILED(CoInitializeEx(NULL, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE))) return;

    hr = CoCreateInstance(&CLSID_DestinationList, NULL, CLSCTX_INPROC_SERVER,
                          &IID_ICustomDestinationList, (void **)&list);
    if (SUCCEEDED(hr)) hr = ICustomDestinationList_SetAppID(list, app_id);
    if (SUCCEEDED(hr)) hr = ICustomDestinationList_BeginList(list, &slots, &IID_IObjectArray, (void **)&removed);
    if (SUCCEEDED(hr)) {
        // Only fixed tasks, no recent documents or custom destinations.
        hr = CoCreateInstance(&CLSID_EnumerableObjectCollection, NULL, CLSCTX_INPROC_SERVER,
                              &IID_IObjectCollection, (void **)&tasks);
        for (i = 0; SUCCEEDED(hr) && i < ARRAYSIZE(actions); ++i) {
            hr = add_task(tasks, path, actions[i], labels[i]);
        }
        if (SUCCEEDED(hr)) hr = IObjectCollection_QueryInterface(tasks, &IID_IObjectArray, (void **)&items);
        if (SUCCEEDED(hr)) hr = ICustomDestinationList_AddUserTasks(list, items);
        if (SUCCEEDED(hr)) hr = ICustomDestinationList_CommitList(list);
        if (FAILED(hr)) ICustomDestinationList_AbortList(list);
    }
    if (items) IObjectArray_Release(items);
    if (tasks) IObjectCollection_Release(tasks);
    if (removed) IObjectArray_Release(removed);
    if (list) ICustomDestinationList_Release(list);
    CoUninitialize();
}
