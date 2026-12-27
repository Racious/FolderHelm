using System;
using System.Collections.Generic;
using System.ComponentModel;
using System.IO;
using System.Runtime.InteropServices;
using System.Text;

namespace FolderHelm.Packaging
{
    /// <summary>
    /// Windows Installer 資料庫 API 的薄包裝。只存取 MSI 檔案本身，
    /// 刻意不宣告任何會開啟安裝工作階段或執行安裝動作的函式。
    /// </summary>
    public sealed class MsiDatabase : IDisposable
    {
        const uint Success = 0, MoreData = 234, NoMoreItems = 259;
        const int ModifyValidate = 8;
        static readonly IntPtr ReadOnlyMode = IntPtr.Zero, CreateMode = new IntPtr(3), TransactMode = new IntPtr(1);

        [StructLayout(LayoutKind.Sequential)]
        struct FileHashInfo { public int Size, Part1, Part2, Part3, Part4; }

        [DllImport("msi.dll", CharSet = CharSet.Unicode)] static extern uint MsiOpenDatabaseW(string path, IntPtr mode, out uint database);
        [DllImport("msi.dll")] static extern uint MsiDatabaseCommit(uint database);
        [DllImport("msi.dll")] static extern uint MsiCloseHandle(uint handle);
        [DllImport("msi.dll", CharSet = CharSet.Unicode)] static extern uint MsiDatabaseImportW(uint database, string folder, string file);
        [DllImport("msi.dll", CharSet = CharSet.Unicode)] static extern uint MsiDatabaseOpenViewW(uint database, string query, out uint view);
        [DllImport("msi.dll")] static extern uint MsiViewExecute(uint view, uint parameters);
        [DllImport("msi.dll")] static extern uint MsiViewFetch(uint view, out uint record);
        [DllImport("msi.dll")] static extern uint MsiViewModify(uint view, int mode, uint record);
        [DllImport("msi.dll", CharSet = CharSet.Unicode)] static extern int MsiViewGetErrorW(uint view, StringBuilder columns, ref uint length);
        [DllImport("msi.dll")] static extern uint MsiCreateRecord(uint fields);
        [DllImport("msi.dll")] static extern uint MsiRecordGetFieldCount(uint record);
        [DllImport("msi.dll", CharSet = CharSet.Unicode)] static extern uint MsiRecordGetStringW(uint record, uint field, StringBuilder value, ref uint length);
        [DllImport("msi.dll", CharSet = CharSet.Unicode)] static extern uint MsiRecordSetStringW(uint record, uint field, string value);
        [DllImport("msi.dll", CharSet = CharSet.Unicode)] static extern uint MsiRecordSetStreamW(uint record, uint field, string path);
        [DllImport("msi.dll")] static extern uint MsiRecordReadStream(uint record, uint field, byte[] buffer, ref uint length);
        [DllImport("msi.dll", CharSet = CharSet.Unicode)] static extern uint MsiGetSummaryInformationW(uint database, string path, uint updates, out uint summary);
        [DllImport("msi.dll", CharSet = CharSet.Unicode)] static extern uint MsiSummaryInfoSetPropertyW(uint summary, uint property, uint type, int number, ref long time, string text);
        [DllImport("msi.dll", CharSet = CharSet.Unicode)] static extern uint MsiSummaryInfoGetPropertyW(uint summary, uint property, out uint type, out int number, out long time, StringBuilder text, ref uint length);
        [DllImport("msi.dll")] static extern uint MsiSummaryInfoPersist(uint summary);
        [DllImport("msi.dll", CharSet = CharSet.Unicode)] static extern uint MsiGetFileHashW(string path, uint options, ref FileHashInfo hash);
        [DllImport("msi.dll", CharSet = CharSet.Unicode)] static extern uint MsiVerifyPackageW(string path);

        uint handle;

        MsiDatabase(string path, IntPtr mode) { Check(MsiOpenDatabaseW(path, mode, out handle), "開啟 " + path); }

        public static MsiDatabase OpenReadOnly(string path) { return new MsiDatabase(path, ReadOnlyMode); }
        public static MsiDatabase OpenForEdit(string path) { return new MsiDatabase(path, TransactMode); }
        public static MsiDatabase Create(string path) { return new MsiDatabase(path, CreateMode); }

        static void Check(uint code, string action)
        {
            if (code != Success)
                throw new InvalidOperationException(action + " 失敗：" + new Win32Exception((int)code).Message + " (" + code + ")");
        }

        public void Commit() { Check(MsiDatabaseCommit(handle), "寫入資料庫"); }

        public void Import(string folder, string file) { Check(MsiDatabaseImportW(handle, folder, file), "匯入 " + file); }

        public void Execute(string query) { Run(query, 0, delegate { }); }

        public void AddStream(string name, string path)
        {
            uint record = MsiCreateRecord(2);
            try
            {
                Check(MsiRecordSetStringW(record, 1, name), "設定資料流名稱");
                Check(MsiRecordSetStreamW(record, 2, path), "讀取 " + path);
                Run("INSERT INTO `_Streams` (`Name`, `Data`) VALUES (?, ?)", record, delegate { });
            }
            finally { MsiCloseHandle(record); }
        }

        public void ReadStream(string name, string destination)
        {
            uint parameters = MsiCreateRecord(1);
            int found = 0;
            try
            {
                Check(MsiRecordSetStringW(parameters, 1, name), "設定資料流名稱");
                Run("SELECT `Data` FROM `_Streams` WHERE `Name` = ?", parameters, delegate(uint view, uint record)
                {
                    found++;
                    using (var output = new FileStream(destination, FileMode.CreateNew))
                    {
                        var buffer = new byte[65536];
                        while (true)
                        {
                            uint length = (uint)buffer.Length;
                            Check(MsiRecordReadStream(record, 1, buffer, ref length), "讀取資料流 " + name);
                            if (length == 0) break;
                            output.Write(buffer, 0, (int)length);
                        }
                    }
                });
            }
            finally { MsiCloseHandle(parameters); }
            if (found != 1) throw new InvalidOperationException("資料流 " + name + " 的數量是 " + found);
        }

        /// <summary>每列以定位字元分隔各欄。查詢不可包含二進位欄位。</summary>
        public string[] Query(string query)
        {
            var rows = new List<string>();
            Run(query, 0, delegate(uint view, uint record)
            {
                var fields = new string[MsiRecordGetFieldCount(record)];
                for (uint field = 1; field <= fields.Length; field++) fields[field - 1] = Text(record, field);
                rows.Add(string.Join("\t", fields));
            });
            return rows.ToArray();
        }

        /// <summary>由 Windows Installer 依 _Validation 表檢查每一列，回傳不合格的列。</summary>
        public string[] Validate(string table)
        {
            var problems = new List<string>();
            Run("SELECT * FROM `" + table + "`", 0, delegate(uint view, uint record)
            {
                uint code = MsiViewModify(view, ModifyValidate, record);
                if (code == Success) return;
                string detail = "";
                for (int guard = 0; guard < 64; guard++)
                {
                    var column = new StringBuilder(256);
                    uint length = (uint)column.Capacity;
                    int error = MsiViewGetErrorW(view, column, ref length);
                    if (error <= 0) break;
                    detail += " " + column + "=" + error;
                }
                problems.Add(table + " / " + Text(record, 1) + "：" + code + detail);
            });
            return problems.ToArray();
        }

        public void SetSummary(uint property, string value) { WriteSummary(property, 30, 0, 0, value); }
        public void SetSummary(uint property, int value) { WriteSummary(property, property == 1 ? 2u : 3u, value, 0, null); }
        public void SetSummary(uint property, DateTime value) { WriteSummary(property, 64, 0, value.ToFileTimeUtc(), null); }

        void WriteSummary(uint property, uint type, int number, long time, string text)
        {
            uint summary;
            Check(MsiGetSummaryInformationW(handle, null, 1, out summary), "開啟摘要資訊");
            try
            {
                Check(MsiSummaryInfoSetPropertyW(summary, property, type, number, ref time, text), "設定摘要資訊 " + property);
                Check(MsiSummaryInfoPersist(summary), "儲存摘要資訊");
            }
            finally { MsiCloseHandle(summary); }
        }

        public string GetSummary(uint property)
        {
            uint summary;
            Check(MsiGetSummaryInformationW(handle, null, 0, out summary), "開啟摘要資訊");
            try
            {
                uint type, length = 1024; int number; long time;
                var text = new StringBuilder((int)length);
                Check(MsiSummaryInfoGetPropertyW(summary, property, out type, out number, out time, text, ref length), "讀取摘要資訊 " + property);
                switch (type)
                {
                    case 0: return "";
                    case 30: return text.ToString();
                    case 64: return DateTime.FromFileTimeUtc(time).ToString("o");
                    default: return number.ToString();
                }
            }
            finally { MsiCloseHandle(summary); }
        }

        /// <summary>無版本資訊的檔案，供安裝程式比對內容用的四段雜湊。</summary>
        public static int[] FileHash(string path)
        {
            var hash = new FileHashInfo();
            hash.Size = Marshal.SizeOf(typeof(FileHashInfo));
            Check(MsiGetFileHashW(path, 0, ref hash), "計算檔案雜湊");
            return new[] { hash.Part1, hash.Part2, hash.Part3, hash.Part4 };
        }

        public static void VerifyIsPackage(string path) { Check(MsiVerifyPackageW(path), "辨識安裝套件"); }

        static string Text(uint record, uint field)
        {
            uint length = 0;
            uint code = MsiRecordGetStringW(record, field, new StringBuilder(1), ref length);
            if (code != MoreData) { Check(code, "讀取欄位"); return ""; }
            length++;
            var text = new StringBuilder((int)length);
            Check(MsiRecordGetStringW(record, field, text, ref length), "讀取欄位");
            return text.ToString();
        }

        void Run(string query, uint parameters, Action<uint, uint> visit)
        {
            uint view;
            Check(MsiDatabaseOpenViewW(handle, query, out view), query);
            try
            {
                Check(MsiViewExecute(view, parameters), query);
                if (!query.StartsWith("SELECT", StringComparison.Ordinal)) return;
                while (true)
                {
                    uint record;
                    uint code = MsiViewFetch(view, out record);
                    if (code == NoMoreItems) return;
                    Check(code, query);
                    try { visit(view, record); }
                    finally { MsiCloseHandle(record); }
                }
            }
            finally { MsiCloseHandle(view); }
        }

        public void Dispose()
        {
            if (handle != 0) { MsiCloseHandle(handle); handle = 0; }
        }
    }
}
