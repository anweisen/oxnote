using System.Diagnostics;
using OfficeIMO.OneNote;

namespace OneNoteHarness;

public static class Program {
  const string Usage = """
    onenote-harness <command> [options]

      run      [--cases DIR] [--work DIR] [--oxnote EXE] [--onenote] [--only NAME]
               Write every case with OfficeIMO, read it back with every reader, compare with the case.
      real     <notebook dir>... [--work DIR] [--oxnote EXE] [--onenote] [--timeout SECONDS]
               Copy real notebooks into the work dir; compare readers against OneNote, then write them back
               with OfficeIMO (unchanged and with one added paragraph) and check that OneNote still reads them.
      probe    <officeimo|oxnote|onenote> <path> [--work DIR] [--oxnote EXE]
               Print one reader's probe as JSON.
      selftest Check the harness's own comparison and OneNote XML parsing (no OneNote needed).

    known-failures.json lists failures that are known and accepted ("case/reader" or "real:<notebook>/<column>[@onenote]"):
    they show as xfail. Exit code 1 on any other failure, and on a known failure that now passes (XPASS), so the
    list stays current. --all-failures ignores the list.
    Exit code 1 when any comparison fails. OneNote is only used with --onenote and only on copies in the work dir.
    """;

  [STAThread]
  public static int Main(string[] args) {
    try {
      if (args.Length == 0) {
        Console.Error.WriteLine(Usage);
        return 2;
      }
      var o = Options.Parse(args.Skip(1).ToArray());
      return args[0] switch {
        "run" => RunCases(o),
        "real" => RunReal(o),
        "probe" => ProbeCmd(o),
        "selftest" => SelfTest.Run(),
        _ => Fail(Usage),
      };
    } catch (Exception e) {
      Console.Error.WriteLine($"error: {e}");
      return 2;
    }
  }

  static int Fail(string msg) {
    Console.Error.WriteLine(msg);
    return 2;
  }

  static int ProbeCmd(Options o) {
    if (o.Positional.Count != 2) return Fail(Usage);
    var probe = Read(o.Positional[0], o.Positional[1], o);
    Console.WriteLine(System.Text.Json.JsonSerializer.Serialize(probe, Json.Options));
    return probe.Errors.Count == 0 ? 0 : 1;
  }

  static Probe Read(string reader, string path, Options o, string? dump = null) => reader switch {
    "officeimo" => OfficeImoReader.Read(path),
    "oxnote" => OxnoteProbe(path, o),
    "onenote" => OneNoteOracle.Read(path, o.Work, dump, o.Timeout),
    _ => throw new ArgumentException($"unknown reader {reader}"),
  };

  static Probe OxnoteProbe(string path, Options o) {
    var probe = new Probe { Reader = "oxnote", Source = path };
    if (o.Oxnote is null || !File.Exists(o.Oxnote)) {
      probe.Errors.Add($"oxnote binary not found ({o.Oxnote ?? "none"}); build it with cargo build -p oxnote-cli");
      return probe;
    }
    var psi = new ProcessStartInfo(o.Oxnote) { RedirectStandardOutput = true, RedirectStandardError = true };
    psi.ArgumentList.Add("probe");
    psi.ArgumentList.Add(path);
    using var p = Process.Start(psi)!;
    var stdout = p.StandardOutput.ReadToEndAsync();
    var stderr = p.StandardError.ReadToEnd();
    p.WaitForExit();
    if (p.ExitCode != 0) {
      probe.Errors.Add($"oxnote probe exited {p.ExitCode}: {stderr.Trim()}");
      return probe;
    }
    var result = System.Text.Json.JsonSerializer.Deserialize<Probe>(stdout.Result, Json.Options)!;
    CheckOxnoteProbe(result);
    return result;
  }

  // A probe without rects comes from an oxnote built before they existed; its rects would be skipped silently.
  public static void CheckOxnoteProbe(Probe probe) {
    if (probe.Sections.SelectMany(s => s.Pages).Any(p => p.ImageRects is null || p.InkRects is null))
      probe.Errors.Add("oxnote probe has no image_rects/ink_rects: stale binary, rebuild with cargo build -p oxnote-cli");
  }

  static string[] Readers(Options o) => o.OneNote ? ["officeimo", "oxnote", "onenote"] : ["officeimo", "oxnote"];

  static int RunCases(Options o) {
    var cases = Cases.Load(o.Cases).Where(c => o.Only is null || c.Spec.Name == o.Only).ToList();
    var readers = Readers(o);
    var rows = new List<string[]>();
    bool ok = true;
    foreach (var (file, spec) in cases) {
      var dir = Path.Combine(o.Work, "cases", spec.Name);
      Reset(dir);
      var expected = Cases.Expected(spec);
      Json.Write(Path.Combine(dir, "expected.json"), expected);
      var row = new List<string> { spec.Name };
      string written;
      try {
        written = OfficeImoWriter.Write(spec, Path.GetDirectoryName(file)!, Path.Combine(dir, "written"));
        row.Add("ok");
      } catch (Exception e) {
        File.WriteAllText(Path.Combine(dir, "write-error.txt"), e.ToString());
        row.Add("ERROR");
        row.AddRange(readers.Select(_ => "-"));
        rows.Add(row.ToArray());
        ok = false;
        continue;
      }
      foreach (var reader in readers) {
        var input = written;
        if (reader == "onenote") {
          input = Path.Combine(dir, "onenote", spec.Notebook);
          CopyDir(written, input);
        }
        var probe = Read(reader, input, o, Path.Combine(dir, "onenote-xml"));
        var diff = Compare.Diff(expected, probe);
        Json.Write(Path.Combine(dir, $"{reader}.json"), probe);
        File.WriteAllLines(Path.Combine(dir, $"{reader}.diff.txt"), diff);
        var rewrote = probe.Notes.Count(n => n.StartsWith("onenote rewrote"));
        var (cell, good) = o.Known.Verdict($"{spec.Name}/{reader}", diff.Count);
        row.Add(rewrote > 0 && diff.Count == 0 ? $"{cell} ({rewrote} rewritten)" : cell);
        ok &= good;
      }
      rows.Add(row.ToArray());
    }
    Table(["case", "write", .. readers], rows);
    Console.WriteLine($"\ndetails: {Path.Combine(o.Work, "cases")}");
    return ok ? 0 : 1;
  }

  static int RunReal(Options o) {
    if (o.Positional.Count == 0) return Fail(Usage);
    var rows = new List<string[]>();
    bool ok = true;
    foreach (var src in o.Positional) {
      var name = Path.GetFileName(Path.GetFullPath(src).TrimEnd(Path.DirectorySeparatorChar));
      var dir = Path.Combine(o.Work, "real", name);
      Reset(dir);
      var original = Path.Combine(dir, "original", name);
      CopyDir(src, original);
      var row = new List<string> { name };

      // Reference: OneNote's own view of a pristine copy, else OfficeIMO's.
      Probe reference;
      if (o.OneNote) {
        var copy = Path.Combine(dir, "onenote-original", name);
        CopyDir(src, copy);
        reference = OneNoteOracle.Read(copy, o.Work, Path.Combine(dir, "xml-original"), o.Timeout);
      } else {
        reference = OfficeImoReader.Read(original);
      }
      Json.Write(Path.Combine(dir, "reference.json"), reference);
      row.Add(reference.Errors.Count == 0 ? $"{reference.Reader}" : "REF ERROR");

      foreach (var reader in new[] { "officeimo", "oxnote" }) {
        var probe = Read(reader, original, o);
        var diff = Compare.Diff(reference, probe);
        Json.Write(Path.Combine(dir, $"{reader}.json"), probe);
        File.WriteAllLines(Path.Combine(dir, $"{reader}.diff.txt"), diff);
        var (cell, good) = o.Known.Verdict($"real:{name}/{reader}{Tier(o)}", diff.Count);
        row.Add(cell);
        ok &= good;
      }

      foreach (var mode in new[] { "resave", "edit" }) {
        var outDir = Path.Combine(dir, mode, name);
        var expected = System.Text.Json.JsonSerializer.Deserialize<Probe>(
          System.Text.Json.JsonSerializer.Serialize(reference, Json.Options), Json.Options)!;
        try {
          var nb = OneNoteNotebookReader.Read(OfficeImoReader.TocPath(original), OfficeImoReader.Unbounded());
          if (mode == "edit") {
            const string added = "oxnote harness edit";
            var section = FirstSectionWithPages(nb) ?? throw new InvalidDataException("no page to edit");
            var outline = new OneNoteOutline { Layout = new OneNoteLayout { X = 1, Y = 40 } };
            var para = new OneNoteParagraph();
            para.Runs.Add(new OneNoteTextRun { Text = added });
            outline.Children.Add(para);
            section.Pages[0].Outlines.Add(outline);
            var key = SectionPath(nb, section);
            expected.Sections.First(s => string.Join("/", s.Path) == key).Pages[0].Texts.Add(added);
          }
          OneNoteNotebookWriter.Write(nb, outDir);
        } catch (Exception e) {
          File.WriteAllText(Path.Combine(dir, $"{mode}-error.txt"), e.ToString());
          var (errCell, errGood) = o.Known.Verdict($"real:{name}/{mode}{Tier(o)}", 1);
          row.Add(errCell == "xfail" ? "xfail (write error)" : "WRITE ERROR");
          ok &= errGood;
          continue;
        }
        var check = o.OneNote
          ? OneNoteOracle.Read(outDir, o.Work, Path.Combine(dir, $"xml-{mode}"), o.Timeout)
          : OfficeImoReader.Read(outDir);
        var d = Compare.Diff(expected, check);
        Json.Write(Path.Combine(dir, $"{mode}.json"), check);
        File.WriteAllLines(Path.Combine(dir, $"{mode}.diff.txt"), d);
        var (cell, good) = o.Known.Verdict($"real:{name}/{mode}{Tier(o)}", d.Count);
        row.Add(cell);
        ok &= good;
      }
      rows.Add(row.ToArray());
    }
    Table(["notebook", "reference", "officeimo", "oxnote", "resave", "edit"], rows);
    Console.WriteLine($"\ndetails: {Path.Combine(o.Work, "real")}");
    return ok ? 0 : 1;
  }

  // Real-notebook results depend on the reference, so their known-failure keys carry the tier.
  static string Tier(Options o) => o.OneNote ? "@onenote" : "";

  static OneNoteSection? FirstSectionWithPages(OneNoteNotebook nb) =>
    nb.Sections.FirstOrDefault(s => s.Pages.Count > 0)
    ?? AllGroups(nb.SectionGroups).SelectMany(g => g.Sections).FirstOrDefault(s => s.Pages.Count > 0);

  static IEnumerable<OneNoteSectionGroup> AllGroups(IEnumerable<OneNoteSectionGroup> gs) =>
    gs.SelectMany(g => AllGroups(g.SectionGroups).Prepend(g));

  static string SectionPath(OneNoteNotebook nb, OneNoteSection target) {
    if (nb.Sections.Contains(target)) return target.Name;
    string? Find(IEnumerable<OneNoteSectionGroup> gs, string prefix) {
      foreach (var g in gs) {
        var p = prefix + g.Name + "/";
        if (g.Sections.Contains(target)) return p + target.Name;
        if (Find(g.SectionGroups, p) is { } hit) return hit;
      }
      return null;
    }
    return Find(nb.SectionGroups, "") ?? target.Name;
  }

  static void Reset(string dir) {
    if (Directory.Exists(dir)) Directory.Delete(dir, true);
    Directory.CreateDirectory(dir);
  }

  static void CopyDir(string from, string to) {
    Directory.CreateDirectory(to);
    foreach (var f in Directory.GetFiles(from, "*", SearchOption.AllDirectories)) {
      var target = Path.Combine(to, Path.GetRelativePath(from, f));
      Directory.CreateDirectory(Path.GetDirectoryName(target)!);
      File.Copy(f, target, true);
    }
  }

  static void Table(string[] header, List<string[]> rows) {
    var all = rows.Prepend(header).ToList();
    var widths = header.Select((_, i) => all.Max(r => i < r.Length ? r[i].Length : 0)).ToArray();
    foreach (var r in all) Console.WriteLine(string.Join("  ", r.Select((c, i) => c.PadRight(widths[i]))).TrimEnd());
  }
}

public sealed class Options {
  public List<string> Positional { get; } = new();
  public string Cases { get; set; } = Path.Combine(AppContext.BaseDirectory, "cases");
  public string Work { get; set; } = Path.Combine(Path.GetTempPath(), "oxnote-harness");
  public string? Oxnote { get; set; }
  public bool OneNote { get; set; }
  bool IgnoreKnown { get; set; }
  // Seconds OneNote may take to load all sections of a notebook.
  public int Timeout { get; set; } = 30;
  public string? Only { get; set; }
  public KnownFailures Known { get; set; } = KnownFailures.None;

  public static Options Parse(string[] args) {
    var o = new Options();
    for (int i = 0; i < args.Length; i++) {
      switch (args[i]) {
        case "--cases": o.Cases = args[++i]; break;
        case "--work": o.Work = args[++i]; break;
        case "--oxnote": o.Oxnote = args[++i]; break;
        case "--onenote": o.OneNote = true; break;
        case "--timeout": o.Timeout = int.Parse(args[++i]); break;
        case "--only": o.Only = args[++i]; break;
        case "--all-failures": o.Known = KnownFailures.None; o.IgnoreKnown = true; break;
        default: o.Positional.Add(args[i]); break;
      }
    }
    o.Work = Path.GetFullPath(o.Work);
    if (!o.IgnoreKnown) o.Known = KnownFailures.Load(Path.Combine(AppContext.BaseDirectory, "known-failures.json"));
    o.Oxnote ??= DefaultOxnote();
    return o;
  }

  // target/debug/oxnote(.exe) of the repository this tool lives in.
  static string? DefaultOxnote() {
    var dir = new DirectoryInfo(AppContext.BaseDirectory);
    while (dir is not null && !File.Exists(Path.Combine(dir.FullName, "Cargo.toml"))) dir = dir.Parent;
    if (dir is null) return null;
    var exe = OperatingSystem.IsWindows() ? "oxnote.exe" : "oxnote";
    return Path.Combine(dir.FullName, "target", "debug", exe);
  }
}
