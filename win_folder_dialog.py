# -*- coding: utf-8 -*-
"""系统原生「文件夹多选」对话框（Windows IFileOpenDialog，纯 ctypes，无第三方依赖）。

调用 pick_folders_native(owner_hwnd, title) 弹出 Windows 资源管理器风格的原生文件夹选择框：
  - 支持按住 Ctrl / Shift 一次选择多个文件夹
  - 完全由系统绘制，任意大小的目录都不卡
  - 返回所选文件夹的绝对路径列表；用户取消返回 []
"""
import ctypes
import ctypes.wintypes as wt
import os
import uuid

ole32 = ctypes.WinDLL("ole32")
HRESULT = ctypes.c_long

CLSID_FileOpenDialog = "{DC1C5A9C-E88A-4dde-A5A1-60F82A20AEF7}"
IID_IFileOpenDialog = "{d57c7288-d4ad-4768-be02-9d969532d960}"
IID_IShellItemArray = "{b63ea76d-1f85-456f-a19c-48159efa858b}"
IID_IShellItem = "{43826d1e-e718-42ee-bc55-a1e261c37bfe}"

FOS_PICKFOLDERS = 0x00000020
FOS_FORCEFILESYSTEM = 0x00000040
FOS_ALLOWMULTISELECT = 0x00000200
FOS_PATHMUSTEXIST = 0x00000800
SIGDN_FILESYSPATH = 0x80058000
CLSCTX_INPROC_SERVER = 0x1
COINIT_APARTMENTTHREADED = 0x2
COINIT_DISABLE_OLE1DDE = 0x4
HR_CANCELLED = 0x800704C7

# vtable 序号（shobjidl_core.h）
IDX_RELEASE = 2
IDX_SHOW = 3
IDX_SET_OPTIONS = 9
IDX_GET_OPTIONS = 10
IDX_SET_DEFAULT_FOLDER = 11
IDX_SET_FOLDER = 12
IDX_SET_FILE_NAME = 15
IDX_SET_TITLE = 17
IDX_SET_OK_LABEL = 18
IDX_GET_RESULTS = 27
IDX_ARRAY_GET_COUNT = 7
IDX_ARRAY_GET_ITEM_AT = 8
IDX_ITEM_GET_DISPLAY_NAME = 5


class _GUID(ctypes.Structure):
    _fields_ = [("Data1", wt.DWORD), ("Data2", wt.WORD), ("Data3", wt.WORD), ("Data4", ctypes.c_ubyte * 8)]

    def __init__(self, text):
        super().__init__()
        u = uuid.UUID(text)
        self.Data1 = u.time_low
        self.Data2 = u.time_mid
        self.Data3 = u.time_hi_version
        b = u.bytes_le
        for i in range(8):
            self.Data4[i] = b[8 + i]


ole32.CoInitializeEx.argtypes = [ctypes.c_void_p, wt.DWORD]
ole32.CoInitializeEx.restype = HRESULT
ole32.CoUninitialize.argtypes = []
ole32.CoUninitialize.restype = None
ole32.CoCreateInstance.argtypes = [ctypes.POINTER(_GUID), ctypes.c_void_p, wt.DWORD,
                                   ctypes.POINTER(_GUID), ctypes.POINTER(ctypes.c_void_p)]
ole32.CoCreateInstance.restype = HRESULT
ole32.CoTaskMemFree.argtypes = [ctypes.c_void_p]
ole32.CoTaskMemFree.restype = None

shell32 = ctypes.WinDLL("shell32")
shell32.SHCreateItemFromParsingName.argtypes = [ctypes.c_wchar_p, ctypes.c_void_p, ctypes.POINTER(_GUID),
                                                ctypes.POINTER(ctypes.c_void_p)]
shell32.SHCreateItemFromParsingName.restype = HRESULT


def _shell_item(path):
    item = ctypes.c_void_p()
    hr = shell32.SHCreateItemFromParsingName(path, None, ctypes.byref(_GUID(IID_IShellItem)), ctypes.byref(item))
    if hr != 0 or not item.value:
        return None
    return item


def _call(obj, idx, restype, argtypes, *args):
    vtbl = ctypes.cast(obj, ctypes.POINTER(ctypes.POINTER(ctypes.c_void_p))).contents
    fn = ctypes.WINFUNCTYPE(restype, ctypes.c_void_p, *argtypes)(vtbl[idx])
    return fn(obj, *args)


def _release(obj):
    try:
        _call(obj, IDX_RELEASE, wt.ULONG, [])
    except Exception:  # noqa
        pass


def _pick_com(owner_hwnd, title, ok_label, initial_dir=None, default_name=None):
    dlg = ctypes.c_void_p()
    hr = ole32.CoCreateInstance(ctypes.byref(_GUID(CLSID_FileOpenDialog)), None, CLSCTX_INPROC_SERVER,
                                ctypes.byref(_GUID(IID_IFileOpenDialog)), ctypes.byref(dlg))
    if hr != 0:
        raise OSError(f"CoCreateInstance(FileOpenDialog) failed: 0x{hr & 0xFFFFFFFF:08X}")
    folder_item = None
    try:
        # 读取原选项并追加：选择文件夹 / 强制文件系统路径 / 允许多选 / 路径必须存在
        opts = wt.DWORD(0)
        _call(dlg, IDX_GET_OPTIONS, HRESULT, [ctypes.POINTER(wt.DWORD)], ctypes.byref(opts))
        new_opts = opts.value | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM | FOS_ALLOWMULTISELECT | FOS_PATHMUSTEXIST
        hr = _call(dlg, IDX_SET_OPTIONS, HRESULT, [wt.DWORD], new_opts)
        if hr != 0:
            raise OSError(f"SetOptions failed: 0x{hr & 0xFFFFFFFF:08X}")
        if title:
            _call(dlg, IDX_SET_TITLE, HRESULT, [ctypes.c_wchar_p], title)
        if ok_label:
            _call(dlg, IDX_SET_OK_LABEL, HRESULT, [ctypes.c_wchar_p], ok_label)
        if initial_dir and os.path.isdir(initial_dir):
            folder_item = _shell_item(initial_dir)
            if folder_item is not None:
                _call(dlg, IDX_SET_FOLDER, HRESULT, [ctypes.c_void_p], folder_item)
        if default_name:
            _call(dlg, IDX_SET_FILE_NAME, HRESULT, [ctypes.c_wchar_p], default_name)

        hr = _call(dlg, IDX_SHOW, HRESULT, [ctypes.c_void_p], ctypes.c_void_p(owner_hwnd) if owner_hwnd else None)
        if (hr & 0xFFFFFFFF) == HR_CANCELLED:
            return []
        if hr != 0:
            raise OSError(f"IFileOpenDialog.Show failed: 0x{hr & 0xFFFFFFFF:08X}")

        arr = ctypes.c_void_p()
        hr = _call(dlg, IDX_GET_RESULTS, HRESULT, [ctypes.POINTER(ctypes.c_void_p)], ctypes.byref(arr))
        if hr != 0:
            raise OSError(f"GetResults failed: 0x{hr & 0xFFFFFFFF:08X}")
        paths = []
        try:
            cnt = wt.DWORD(0)
            hr = _call(arr, IDX_ARRAY_GET_COUNT, HRESULT, [ctypes.POINTER(wt.DWORD)], ctypes.byref(cnt))
            if hr != 0:
                raise OSError(f"GetCount failed: 0x{hr & 0xFFFFFFFF:08X}")
            # 注意：IShellItemArray::GetItemAt(DWORD dwIndex, IShellItem **ppsi) 没有 REFIID 参数
            for i in range(cnt.value):
                item = ctypes.c_void_p()
                hr = _call(arr, IDX_ARRAY_GET_ITEM_AT, HRESULT,
                           [wt.DWORD, ctypes.POINTER(ctypes.c_void_p)],
                           i, ctypes.byref(item))
                if hr != 0 or not item.value:
                    continue
                try:
                    name_ptr = ctypes.c_void_p()
                    hr = _call(item, IDX_ITEM_GET_DISPLAY_NAME, HRESULT,
                               [wt.DWORD, ctypes.POINTER(ctypes.c_void_p)], SIGDN_FILESYSPATH, ctypes.byref(name_ptr))
                    if hr == 0 and name_ptr.value:
                        paths.append(ctypes.wstring_at(name_ptr.value))
                        ole32.CoTaskMemFree(name_ptr)
                finally:
                    _release(item)
        finally:
            _release(arr)
        return paths
    finally:
        if folder_item is not None:
            _release(folder_item)
        _release(dlg)


def pick_folders_native(owner_hwnd=None, title="选择文件夹（可多选）", ok_label="添加所选",
                        initial_dir=None, default_name=None):
    """弹出系统原生文件夹多选对话框；返回绝对路径列表（取消返回 []）。

    initial_dir: 打开时定位到的目录；default_name: 预填到名称框的文本（一般无需使用）。
    """
    hr = ole32.CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE)
    need_uninit = hr in (0, 1)  # S_OK / S_FALSE
    if hr not in (0, 1) and (hr & 0xFFFFFFFF) != 0x80010106:  # RPC_E_CHANGED_MODE 时仍尝试
        raise OSError(f"CoInitializeEx failed: 0x{hr & 0xFFFFFFFF:08X}")
    try:
        return _pick_com(owner_hwnd, title, ok_label, initial_dir=initial_dir, default_name=default_name)
    finally:
        if need_uninit:
            ole32.CoUninitialize()
