using System.Diagnostics;
using System.Net;
using System.Security.Cryptography;
using System.Text.RegularExpressions;
using System.Xml.Linq;

namespace OneNoteHarness;

// Real OneNote (desktop, COM API) as the reference reader. It opens a local notebook folder, exports the hierarchy
// and every page as XML, and closes the notebook again. It only ever touches folders below the harness work root:
// the user's own notebooks are open in the same OneNote instance.
[System.Runtime.Versioning.SupportedOSPlatform("windows")]
public static class OneNoteOracle {
  static readonly XNamespace One = "http://schemas.microsoft.com/office/onenote/2013/onenote";
  static readonly Regex Tags = new("<[^>]+>", RegexOptions.Compiled);


  [System.Runtime.Versioning.SupportedOSPlatformGuard("windows")]
  public static bool Available() =>
    OperatingSystem.IsWindows() && Type.GetTypeFromProgID("OneNote.Application") is not null;

  public static Probe Read(string notebookDir, string workRoot, string? dumpDir = null, int timeoutSec = 30) {
    var probe = new Probe { Reader = "onenote", Source = notebookDir };
    var full = Path.GetFullPath(notebookDir);
    var root = Path.GetFullPath(workRoot).TrimEnd(Path.DirectorySeparatorChar) + Path.DirectorySeparatorChar;
    if (!full.StartsWith(root, StringComparison.OrdinalIgnoreCase) || !Directory.Exists(full)) {
      probe.Errors.Add($"refusing to open {full}: not a folder below the work root {root}");
      return probe;
    }
    if (!Available()) {
      probe.Errors.Add("OneNote COM API not available");
      return probe;
    }

    var dump = dumpDir ?? Path.Combine(Path.GetTempPath(), "oxnote-oracle-" + Guid.NewGuid().ToString("N"));
    if (Directory.Exists(dump)) Directory.Delete(dump, true);
    var before = Snapshot(full);

    var psi = new ProcessStartInfo("powershell.exe") { RedirectStandardOutput = true, RedirectStandardError = true };
    foreach (var a in new[] { "-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File", Script,
               "-Notebook", full, "-Dump", dump, "-TimeoutSec", timeoutSec.ToString() })
      psi.ArgumentList.Add(a);
    using (var p = Process.Start(psi)!) {
      var stdout = p.StandardOutput.ReadToEndAsync();
      var stderr = p.StandardError.ReadToEnd();
      p.WaitForExit();
      if (p.ExitCode != 0 || stderr.Trim().Length > 0) probe.Errors.Add($"oracle.ps1 exited {p.ExitCode}: {stderr.Trim()} {stdout.Result.Trim()}");
    }

    probe.Errors.AddRange(Lines(Path.Combine(dump, "errors.txt")));
    probe.Notes.AddRange(Lines(Path.Combine(dump, "notes.txt")));
    var hierarchy = Path.Combine(dump, "hierarchy.xml");
    if (File.Exists(hierarchy)) Hierarchy(probe, XElement.Parse(File.ReadAllText(hierarchy)), new List<string>(), dump);
    if (dumpDir is null) Directory.Delete(dump, true);

    var after = Snapshot(full);
    foreach (var (file, hash) in after) {
      if (!before.TryGetValue(file, out var old)) probe.Notes.Add($"onenote created {file}");
      else if (old != hash) probe.Notes.Add($"onenote rewrote {file}");
    }
    foreach (var file in before.Keys.Where(f => !after.ContainsKey(f))) probe.Notes.Add($"onenote removed {file}");
    return probe;
  }

  static string Script => Path.Combine(AppContext.BaseDirectory, "oracle.ps1");

  static IEnumerable<string> Lines(string path) =>
    File.Exists(path) ? File.ReadAllLines(path).Where(l => l.Trim().Length > 0) : [];

  static void Hierarchy(Probe probe, XElement node, List<string> prefix, string dump) {
    foreach (var el in node.Elements()) {
      if (el.Name == One + "SectionGroup") {
        if ((string?)el.Attribute("isRecycleBin") == "true") continue;
        Hierarchy(probe, el, prefix.Append((string?)el.Attribute("name") ?? "").ToList(), dump);
      } else if (el.Name == One + "Section") {
        var name = (string?)el.Attribute("name") ?? "";
        var ps = new ProbeSection { Path = prefix.Append(name).ToList() };
        foreach (var flag in new[] { "locked", "encrypted", "readOnly", "isInRecycleBin", "areAllPagesAvailable" }) {
          var v = (string?)el.Attribute(flag);
          if (v is not null && !(flag == "areAllPagesAvailable" && v == "true")) probe.Notes.Add($"section {name}: {flag}={v}");
        }
        foreach (var page in el.Elements(One + "Page")) {
          var id = (string)page.Attribute("ID")!;
          var file = Path.Combine(dump, "pages", Regex.Replace(id.Replace("{", "").Replace("}", ""), "[^0-9A-Za-z-]", "_") + ".xml");
          if (!File.Exists(file)) {
            probe.Errors.Add($"page '{(string?)page.Attribute("name")}' in {name}: no content exported");
            continue;
          }
          ps.Pages.Add(PageProbe(XElement.Parse(File.ReadAllText(file))));
        }
        probe.Sections.Add(ps);
      }
    }
  }

  public static ProbePage PageProbe(XElement page) {
    var pp = new ProbePage {
      Title = Norm.Text(string.Join(" ", page.Element(One + "Title")?.Descendants(One + "T").Select(T) ?? [])),
      Level = int.TryParse((string?)page.Attribute("pageLevel"), out var lvl) ? lvl - 1 : 0,
      ImageRects = new(),
      InkRects = new(),
    };
    foreach (var el in page.Elements()) {
      if (el.Name == One + "Outline") {
        foreach (var oe in el.Elements(One + "OEChildren").Elements(One + "OE")) Oe(pp, oe, null);
      } else {
        Leaf(pp, el);
        PageRect(pp, el);
      }
    }
    return pp;
  }

  static void Oe(ProbePage pp, XElement oe, List<string>? inTable) {
    foreach (var el in oe.Elements()) {
      if (el.Name == One + "T") {
        var text = Norm.Text(T(el));
        if (text.Length == 0) continue;
        if (inTable is not null) inTable.Add(text);
        else pp.Texts.Add(text);
      } else if (el.Name == One + "Table") {
        var rows = new List<List<string>>();
        foreach (var row in el.Elements(One + "Row")) {
          var cells = new List<string>();
          foreach (var cell in row.Elements(One + "Cell")) {
            var parts = new List<string>();
            foreach (var child in cell.Elements(One + "OEChildren").Elements(One + "OE")) Oe(pp, child, parts);
            cells.Add(string.Join(" ", parts));
          }
          rows.Add(cells);
        }
        pp.Tables.Add(rows);
      } else if (el.Name == One + "OEChildren") {
        foreach (var child in el.Elements(One + "OE")) Oe(pp, child, inTable);
      } else {
        Leaf(pp, el);
      }
    }
  }

  static void Leaf(ProbePage pp, XElement el) {
    var n = el.Name.LocalName;
    if (el.Name.Namespace != One) return;
    if (n == "Image") pp.Images++;
    else if (n is "InsertedFile" or "MediaFile") pp.Files++;
    else if (n is "InkDrawing" or "InkWord" or "InkParagraph") pp.InkObjects++;
  }

  static void PageRect(ProbePage pp, XElement el) {
    var rects = el.Name == One + "Image" ? pp.ImageRects : el.Name == One + "InkDrawing" ? pp.InkRects : null;
    if (rects is null) return;
    var pos = el.Element(One + "Position");
    var size = el.Element(One + "Size");
    rects.Add([Num(pos, "x"), Num(pos, "y"), Num(size, "width"), Num(size, "height")]);
  }

  static double Num(XElement? el, string attr) =>
    double.TryParse((string?)el?.Attribute(attr), System.Globalization.NumberStyles.Float,
      System.Globalization.CultureInfo.InvariantCulture, out var v) ? v : 0;

  static string T(XElement t) => WebUtility.HtmlDecode(Tags.Replace(t.Value, ""));

  static Dictionary<string, string> Snapshot(string dir) =>
    Directory.GetFiles(dir, "*", SearchOption.AllDirectories)
      .ToDictionary(f => Path.GetRelativePath(dir, f), f => Convert.ToHexString(SHA256.HashData(File.ReadAllBytes(f))));
}
