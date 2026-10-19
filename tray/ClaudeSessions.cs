// Claude Sessions — icono de bandeja con el historial de sesiones de Claude Code.
// Lee ~/.claude/projects/*/*.jsonl (todas: app de escritorio, VS Code y CLI).
// C# 5 a proposito: compila con el csc.exe que trae Windows (ver build.cmd).

using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Drawing;
using System.Drawing.Drawing2D;
using System.IO;
using System.Linq;
using System.Runtime.InteropServices;
using System.Text;
using System.Text.RegularExpressions;
using System.Threading;
using System.Web.Script.Serialization;
using System.Windows.Forms;
using Microsoft.Win32;

namespace ClaudeSessions
{
    class Session
    {
        public string Id;
        public string FilePath;
        public string Cwd;
        public string Title;
        public string FirstPrompt;
        public string LastPrompt;
        public string Origin;
        public DateTime LastWrite;
        public long Size;
        public string SearchText;

        public string Project
        {
            get
            {
                if (string.IsNullOrEmpty(Cwd)) return "?";
                string norm = Cwd.TrimEnd('\\', '/');
                int wt = norm.IndexOf(@"\.claude\worktrees\", StringComparison.OrdinalIgnoreCase);
                if (wt > 0)
                {
                    string repo = Path.GetFileName(norm.Substring(0, wt));
                    return repo + " · " + Path.GetFileName(norm);
                }
                return Path.GetFileName(norm);
            }
        }
    }

    static class Store
    {
        static readonly Dictionary<string, Session> cache = new Dictionary<string, Session>(StringComparer.OrdinalIgnoreCase);
        static readonly HashSet<string> empty = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
        static readonly object gate = new object();
        static readonly JavaScriptSerializer json = new JavaScriptSerializer { MaxJsonLength = int.MaxValue, RecursionLimit = 256 };

        public static string Root
        {
            get
            {
                string cfg = Environment.GetEnvironmentVariable("CLAUDE_CONFIG_DIR");
                if (string.IsNullOrEmpty(cfg))
                    cfg = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.UserProfile), ".claude");
                return Path.Combine(cfg, "projects");
            }
        }

        // Relee solo los archivos que cambiaron desde la ultima vez.
        public static List<Session> Load()
        {
            lock (gate)
            {
                var seen = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
                var result = new List<Session>();
                if (!Directory.Exists(Root)) return result;

                foreach (string dir in Directory.GetDirectories(Root))
                {
                    string[] files;
                    try { files = Directory.GetFiles(dir, "*.jsonl", SearchOption.TopDirectoryOnly); }
                    catch { continue; }

                    foreach (string path in files)
                    {
                        seen.Add(path);
                        FileInfo fi;
                        try { fi = new FileInfo(path); } catch { continue; }
                        string key = path + "|" + fi.LastWriteTimeUtc.Ticks + "|" + fi.Length;

                        Session s;
                        if (cache.TryGetValue(path, out s) && s.LastWrite == fi.LastWriteTime && s.Size == fi.Length)
                        {
                            result.Add(s);
                            continue;
                        }
                        if (empty.Contains(key)) continue;

                        s = Parse(fi);
                        if (s == null) { empty.Add(key); cache.Remove(path); continue; }
                        cache[path] = s;
                        result.Add(s);
                    }
                }

                foreach (string gone in cache.Keys.Where(k => !seen.Contains(k)).ToList())
                    cache.Remove(gone);

                result.Sort((a, b) => b.LastWrite.CompareTo(a.LastWrite));
                return result;
            }
        }

        static Session Parse(FileInfo fi)
        {
            var s = new Session
            {
                Id = Path.GetFileNameWithoutExtension(fi.Name),
                FilePath = fi.FullName,
                LastWrite = fi.LastWriteTime,
                Size = fi.Length
            };
            try
            {
                ReadHead(fi, s);
                ReadTail(fi, s);
            }
            catch (IOException) { }
            catch (UnauthorizedAccessException) { }

            // Sesiones sin ningun mensaje humano (solo snapshots, etc.) no aportan nada.
            if (s.FirstPrompt == null && s.Title == null) return null;
            if (s.Title == null) s.Title = s.FirstPrompt;
            if (s.Origin == null) s.Origin = "?";
            s.SearchText = string.Join("\n", new[] { s.Title, s.FirstPrompt, s.LastPrompt, s.Cwd, s.Id, s.Origin }
                .Where(x => x != null)).ToLowerInvariant();
            return s;
        }

        static FileStream OpenShared(FileInfo fi)
        {
            return new FileStream(fi.FullName, FileMode.Open, FileAccess.Read, FileShare.ReadWrite | FileShare.Delete);
        }

        static void ReadHead(FileInfo fi, Session s)
        {
            using (var fs = OpenShared(fi))
            using (var r = new StreamReader(fs, Encoding.UTF8))
            {
                string line;
                int n = 0;
                while ((line = r.ReadLine()) != null && n++ < 400)
                {
                    if (line.Length > 300000) continue;
                    bool isUser = line.Contains("\"type\":\"user\"");
                    if (!isUser && s.Cwd != null) continue;
                    if (!isUser && !line.Contains("\"cwd\"")) continue;

                    var o = ParseLine(line);
                    if (o == null) continue;
                    if (s.Cwd == null) s.Cwd = Str(o, "cwd");
                    if (s.Origin == null) s.Origin = OriginName(Str(o, "entrypoint"));
                    if (isUser && s.FirstPrompt == null)
                    {
                        s.FirstPrompt = HumanText(o);
                        if (s.FirstPrompt != null && s.Cwd != null) return;
                    }
                }
            }
        }

        // Titulo y ultimo prompt se re-escriben al final del archivo; con leer la cola alcanza.
        static void ReadTail(FileInfo fi, Session s)
        {
            const int window = 512 * 1024;
            string text;
            using (var fs = OpenShared(fi))
            {
                long start = Math.Max(0, fs.Length - window);
                fs.Seek(start, SeekOrigin.Begin);
                var buf = new byte[fs.Length - start];
                int read = 0;
                while (read < buf.Length)
                {
                    int got = fs.Read(buf, read, buf.Length - read);
                    if (got <= 0) break;
                    read += got;
                }
                text = Encoding.UTF8.GetString(buf, 0, read);
                if (start > 0)
                {
                    int nl = text.IndexOf('\n');
                    text = nl >= 0 ? text.Substring(nl + 1) : "";
                }
            }

            string custom = null, ai = null, summary = null;
            var lines = text.Split('\n');
            for (int i = lines.Length - 1; i >= 0; i--)
            {
                string line = lines[i];
                if (line.Length == 0 || line.Length > 300000) continue;
                if (custom == null && line.Contains("\"customTitle\""))
                    custom = Str(ParseLine(line), "customTitle");
                else if (ai == null && line.Contains("\"aiTitle\""))
                    ai = Str(ParseLine(line), "aiTitle");
                else if (summary == null && line.Contains("\"type\":\"summary\""))
                    summary = Str(ParseLine(line), "summary");
                else if (s.LastPrompt == null && line.Contains("\"lastPrompt\""))
                    s.LastPrompt = Clean(Str(ParseLine(line), "lastPrompt"));
                else if (s.LastPrompt == null && line.Contains("\"type\":\"user\""))
                    s.LastPrompt = HumanText(ParseLine(line));
            }
            s.Title = Clean(custom ?? ai ?? summary);
        }

        static Dictionary<string, object> ParseLine(string line)
        {
            try { return json.DeserializeObject(line) as Dictionary<string, object>; }
            catch { return null; }
        }

        static string Str(Dictionary<string, object> o, string key)
        {
            object v;
            if (o == null || !o.TryGetValue(key, out v)) return null;
            return v as string;
        }

        static readonly Regex cmdName = new Regex("<command-name>(.*?)</command-name>", RegexOptions.Singleline);
        static readonly Regex cmdArgs = new Regex("<command-args>(.*?)</command-args>", RegexOptions.Singleline);

        // Texto escrito por una persona, o null si la linea es un tool_result, meta, recordatorio, etc.
        static string HumanText(Dictionary<string, object> o)
        {
            if (o == null) return null;
            object meta;
            if (o.TryGetValue("isMeta", out meta) && meta is bool && (bool)meta) return null;
            if (o.TryGetValue("isCompactSummary", out meta) && meta is bool && (bool)meta) return null;
            if (o.TryGetValue("isSidechain", out meta) && meta is bool && (bool)meta) return null;

            object msgObj;
            if (!o.TryGetValue("message", out msgObj)) return null;
            var msg = msgObj as Dictionary<string, object>;
            if (msg == null) return null;
            object content;
            if (!msg.TryGetValue("content", out content)) return null;

            string text = content as string;
            var arr = content as object[];
            if (text == null && arr != null)
            {
                foreach (var part in arr)
                {
                    var p = part as Dictionary<string, object>;
                    if (p == null) continue;
                    string type = Str(p, "type");
                    if (type == "tool_result") return null;
                    if (type == "text" && text == null) text = Str(p, "text");
                }
            }
            if (text == null) return null;

            text = text.Trim();
            if (text.StartsWith("<command-name>") || text.Contains("<command-name>"))
            {
                var m = cmdName.Match(text);
                if (!m.Success) return null;
                var a = cmdArgs.Match(text);
                return Clean(m.Groups[1].Value + (a.Success ? " " + a.Groups[1].Value : ""));
            }
            if (text.StartsWith("<") || text.StartsWith("Caveat:") || text.StartsWith("[Request interrupted"))
                return null;
            return Clean(text);
        }

        static readonly Regex ws = new Regex(@"\s+");

        static string Clean(string t)
        {
            if (string.IsNullOrWhiteSpace(t)) return null;
            t = ws.Replace(t, " ").Trim();
            return t.Length > 300 ? t.Substring(0, 300) + "…" : t;
        }

        static string OriginName(string entry)
        {
            if (entry == null) return null;
            switch (entry)
            {
                case "claude-desktop": return "App";
                case "claude-vscode": return "VS Code";
                case "cli": return "CLI";
                default:
                    return entry.StartsWith("sdk") ? "SDK" : entry;
            }
        }
    }

    class PopupForm : Form
    {
        [DllImport("user32.dll", CharSet = CharSet.Unicode)]
        static extern IntPtr SendMessage(IntPtr hWnd, int msg, IntPtr wParam, string lParam);
        const int EM_SETCUEBANNER = 0x1501;

        readonly TextBox search = new TextBox();
        readonly ComboBox originFilter = new ComboBox();
        readonly ListView list = new ListView();
        readonly Label details = new Label();
        readonly Label status = new Label();
        List<Session> all = new List<Session>();
        List<Session> shown = new List<Session>();
        public DateTime HiddenAt = DateTime.MinValue;
        float scale = 1f;

        public PopupForm()
        {
            Text = "Sesiones de Claude";
            FormBorderStyle = FormBorderStyle.FixedToolWindow;
            ControlBox = false;
            ShowInTaskbar = false;
            TopMost = true;
            StartPosition = FormStartPosition.Manual;
            KeyPreview = true;
            Font = new Font("Segoe UI", 9f);
            using (var g = CreateGraphics()) scale = g.DpiX / 96f;
            ClientSize = new Size(S(640), S(520));
            Padding = new Padding(S(8));

            var top = new TableLayoutPanel { Dock = DockStyle.Top, Height = S(30), ColumnCount = 2 };
            top.ColumnStyles.Add(new ColumnStyle(SizeType.Percent, 100));
            top.ColumnStyles.Add(new ColumnStyle(SizeType.Absolute, S(100)));
            search.Dock = DockStyle.Fill;
            originFilter.Dock = DockStyle.Fill;
            originFilter.DropDownStyle = ComboBoxStyle.DropDownList;
            originFilter.Items.AddRange(new object[] { "Todas", "App", "VS Code", "CLI" });
            originFilter.SelectedIndex = 0;
            top.Controls.Add(search, 0, 0);
            top.Controls.Add(originFilter, 1, 0);

            list.Dock = DockStyle.Fill;
            list.View = View.Details;
            list.FullRowSelect = true;
            list.HideSelection = false;
            list.MultiSelect = false;
            list.HeaderStyle = ColumnHeaderStyle.Nonclickable;
            list.Columns.Add("Sesión", S(330));
            list.Columns.Add("Proyecto", S(140));
            list.Columns.Add("Origen", S(60));
            list.Columns.Add("Cuándo", S(80));

            details.Dock = DockStyle.Bottom;
            details.Height = S(78);
            details.ForeColor = SystemColors.GrayText;
            details.Padding = new Padding(0, S(6), 0, 0);
            details.AutoEllipsis = true;

            status.Dock = DockStyle.Bottom;
            status.Height = S(20);
            status.ForeColor = SystemColors.GrayText;
            status.Text = "Enter: retomar · Clic derecho: más opciones · Esc: cerrar";

            Controls.Add(list);
            Controls.Add(details);
            Controls.Add(status);
            Controls.Add(top);

            var menu = new ContextMenuStrip();
            menu.Items.Add("Retomar en terminal", null, delegate { Resume(Selected); });
            menu.Items.Add("Copiar comando de resume", null, delegate { CopyResume(Selected); });
            menu.Items.Add("Copiar ID de sesión", null, delegate { if (Selected != null) Clipboard.SetText(Selected.Id); });
            menu.Items.Add(new ToolStripSeparator());
            menu.Items.Add("Abrir carpeta del proyecto", null, delegate { OpenFolder(Selected); });
            menu.Items.Add("Mostrar transcript (.jsonl)", null, delegate
            {
                if (Selected != null) Process.Start("explorer.exe", "/select,\"" + Selected.FilePath + "\"");
            });
            list.ContextMenuStrip = menu;

            search.TextChanged += delegate { ApplyFilter(); };
            originFilter.SelectedIndexChanged += delegate { ApplyFilter(); };
            list.SelectedIndexChanged += delegate { ShowDetails(); };
            list.DoubleClick += delegate { Resume(Selected); };
            search.KeyDown += OnSearchKey;
            list.KeyDown += (o, e) => { if (e.KeyCode == Keys.Enter) { Resume(Selected); e.Handled = true; } };
            KeyDown += (o, e) => { if (e.KeyCode == Keys.Escape) HidePopup(); };
            Deactivate += delegate { HidePopup(); };
        }

        int S(int px) { return (int)Math.Round(px * scale); }

        Session Selected
        {
            get { return list.SelectedIndices.Count == 0 ? null : shown[list.SelectedIndices[0]]; }
        }

        protected override void OnHandleCreated(EventArgs e)
        {
            base.OnHandleCreated(e);
            SendMessage(search.Handle, EM_SETCUEBANNER, (IntPtr)1, "Buscar por título, prompt, carpeta o ID…");
        }

        public void ShowPopup()
        {
            var wa = Screen.FromPoint(Cursor.Position).WorkingArea;
            Location = new Point(wa.Right - Width - S(12), wa.Bottom - Height - S(12));
            Show();
            Activate();
            search.Focus();
            search.SelectAll();
            Reload();
        }

        void HidePopup()
        {
            if (!Visible) return;
            HiddenAt = DateTime.Now;
            Hide();
        }

        public void Reload()
        {
            ThreadPool.QueueUserWorkItem(delegate
            {
                var data = Store.Load();
                if (IsDisposed) return;
                BeginInvoke((Action)delegate { all = data; ApplyFilter(); });
            });
        }

        void ApplyFilter()
        {
            string[] terms = search.Text.ToLowerInvariant().Split(new[] { ' ' }, StringSplitOptions.RemoveEmptyEntries);
            string origin = originFilter.SelectedIndex > 0 ? (string)originFilter.SelectedItem : null;
            string prevId = Selected != null ? Selected.Id : null;

            shown = all.Where(s => (origin == null || s.Origin == origin) && terms.All(t => s.SearchText.Contains(t))).ToList();

            list.BeginUpdate();
            list.Items.Clear();
            foreach (var s in shown)
            {
                var item = new ListViewItem(s.Title);
                item.SubItems.Add(s.Project);
                item.SubItems.Add(s.Origin);
                item.SubItems.Add(When(s.LastWrite));
                item.ToolTipText = s.FirstPrompt;
                list.Items.Add(item);
            }
            list.EndUpdate();

            int idx = prevId == null ? 0 : Math.Max(0, shown.FindIndex(s => s.Id == prevId));
            if (shown.Count > 0) { list.Items[idx].Selected = true; list.EnsureVisible(idx); }
            ShowDetails();
            Text = "Sesiones de Claude — " + shown.Count + (shown.Count == all.Count ? "" : " de " + all.Count);
        }

        void ShowDetails()
        {
            var s = Selected;
            if (s == null) { details.Text = ""; return; }
            details.Text = "Primer prompt: " + (s.FirstPrompt ?? "—") + "\n"
                + "Último prompt: " + (s.LastPrompt ?? "—") + "\n"
                + s.Cwd + "  ·  " + s.Id + "  ·  " + s.LastWrite.ToString("dd/MM/yyyy HH:mm");
        }

        void OnSearchKey(object sender, KeyEventArgs e)
        {
            if (shown.Count == 0) return;
            int i = list.SelectedIndices.Count > 0 ? list.SelectedIndices[0] : 0;
            if (e.KeyCode == Keys.Down || e.KeyCode == Keys.Up)
            {
                i = Math.Max(0, Math.Min(shown.Count - 1, i + (e.KeyCode == Keys.Down ? 1 : -1)));
                list.Items[i].Selected = true;
                list.EnsureVisible(i);
                e.Handled = true;
            }
            else if (e.KeyCode == Keys.Enter)
            {
                Resume(Selected);
                e.Handled = e.SuppressKeyPress = true;
            }
        }

        static string When(DateTime t)
        {
            var d = DateTime.Now - t;
            if (d.TotalMinutes < 1) return "recién";
            if (d.TotalMinutes < 60) return "hace " + (int)d.TotalMinutes + " min";
            if (t.Date == DateTime.Today) return "hoy " + t.ToString("HH:mm");
            if (t.Date == DateTime.Today.AddDays(-1)) return "ayer " + t.ToString("HH:mm");
            if (d.TotalDays < 7) return t.ToString("ddd HH:mm");
            return t.ToString(t.Year == DateTime.Now.Year ? "dd MMM" : "dd/MM/yy");
        }

        static string ResumeCommand(Session s)
        {
            return "claude --resume " + s.Id;
        }

        void CopyResume(Session s)
        {
            if (s == null) return;
            Clipboard.SetText(string.IsNullOrEmpty(s.Cwd)
                ? ResumeCommand(s)
                : "cd \"" + s.Cwd + "\" && " + ResumeCommand(s));
        }

        void OpenFolder(Session s)
        {
            if (s == null) return;
            if (Directory.Exists(s.Cwd)) Process.Start("explorer.exe", "\"" + s.Cwd + "\"");
            else MessageBox.Show(this, "La carpeta ya no existe:\n" + s.Cwd, Text);
        }

        void Resume(Session s)
        {
            if (s == null) return;
            if (string.IsNullOrEmpty(s.Cwd) || !Directory.Exists(s.Cwd))
            {
                // claude --resume busca la sesion por la carpeta; si se borro (p. ej. un worktree), no hay donde abrirla.
                MessageBox.Show(this,
                    "La carpeta de esta sesión ya no existe:\n" + s.Cwd + "\n\n"
                    + "Si la volvés a crear (por ejemplo, el worktree), se puede retomar. "
                    + "El transcript sigue en:\n" + s.FilePath, Text);
                return;
            }

            string wt = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),
                @"Microsoft\WindowsApps\wt.exe");
            try
            {
                if (File.Exists(wt))
                    Process.Start(wt, "-d \"" + s.Cwd + "\" cmd /k " + ResumeCommand(s));
                else
                    Process.Start(new ProcessStartInfo("cmd.exe", "/k " + ResumeCommand(s)) { WorkingDirectory = s.Cwd });
                HidePopup();
            }
            catch (Exception ex)
            {
                MessageBox.Show(this, "No se pudo abrir la terminal: " + ex.Message, Text);
            }
        }
    }

    class TrayApp : ApplicationContext
    {
        const string RunKey = @"Software\Microsoft\Windows\CurrentVersion\Run";
        const string RunName = "ClaudeSessions";

        readonly NotifyIcon tray = new NotifyIcon();
        readonly PopupForm popup = new PopupForm();
        readonly ToolStripMenuItem autostart;

        public TrayApp()
        {
            var menu = new ContextMenuStrip();
            menu.Items.Add("Abrir", null, delegate { popup.ShowPopup(); });
            autostart = new ToolStripMenuItem("Iniciar con Windows", null, delegate { ToggleAutostart(); });
            autostart.Checked = AutostartEnabled();
            menu.Items.Add(autostart);
            menu.Items.Add(new ToolStripSeparator());
            menu.Items.Add("Salir", null, delegate { tray.Visible = false; Application.Exit(); });

            tray.Icon = MakeIcon();
            tray.Text = "Sesiones de Claude";
            tray.ContextMenuStrip = menu;
            tray.MouseClick += (o, e) =>
            {
                if (e.Button != MouseButtons.Left) return;
                // El clic en el icono primero desactiva el popup (lo oculta); no reabrirlo en ese mismo clic.
                if (popup.Visible || (DateTime.Now - popup.HiddenAt).TotalMilliseconds < 300) return;
                popup.ShowPopup();
            };
            tray.Visible = true;

            var h = popup.Handle; // crea el handle para poder hacer BeginInvoke antes de mostrarlo
            popup.Reload();
        }

        static bool AutostartEnabled()
        {
            using (var k = Registry.CurrentUser.OpenSubKey(RunKey))
                return k != null && k.GetValue(RunName) != null;
        }

        void ToggleAutostart()
        {
            using (var k = Registry.CurrentUser.OpenSubKey(RunKey, true))
            {
                if (k == null) return;
                if (AutostartEnabled()) k.DeleteValue(RunName, false);
                else k.SetValue(RunName, "\"" + Application.ExecutablePath + "\"");
            }
            autostart.Checked = AutostartEnabled();
        }

        static Icon MakeIcon()
        {
            var bmp = new Bitmap(32, 32);
            using (var g = Graphics.FromImage(bmp))
            {
                g.SmoothingMode = SmoothingMode.AntiAlias;
                g.TextRenderingHint = System.Drawing.Text.TextRenderingHint.AntiAliasGridFit;
                using (var b = new SolidBrush(Color.FromArgb(217, 119, 87)))
                    g.FillEllipse(b, 1, 1, 30, 30);
                using (var pen = new Pen(Color.White, 3f))
                {
                    // reloj: historial
                    g.DrawEllipse(pen, 8, 8, 16, 16);
                    g.DrawLine(pen, 16, 11, 16, 16);
                    g.DrawLine(pen, 16, 16, 20, 19);
                }
            }
            return Icon.FromHandle(bmp.GetHicon());
        }
    }

    static class Program
    {
        [DllImport("user32.dll")]
        static extern bool SetProcessDPIAware();

        [STAThread]
        static void Main(string[] args)
        {
            // ClaudeSessions.exe --dump salida.tsv: vuelca lo que ve el indice, para diagnosticar sin abrir la UI.
            if (args.Length == 2 && args[0] == "--dump")
            {
                var sw = Stopwatch.StartNew();
                var rows = Store.Load();
                var lines = rows.Select(s => string.Join("\t", s.LastWrite.ToString("yyyy-MM-dd HH:mm"), s.Origin, s.Project, s.Title, s.Cwd));
                File.WriteAllLines(args[1], new[] { rows.Count + " sesiones en " + sw.ElapsedMilliseconds + " ms" }.Concat(lines));
                return;
            }

            bool created;
            using (new Mutex(true, @"Local\ClaudeSessionsTray", out created))
            {
                if (!created) return;
                SetProcessDPIAware();
                Application.EnableVisualStyles();
                Application.SetCompatibleTextRenderingDefault(false);
                Application.Run(new TrayApp());
            }
        }
    }
}
