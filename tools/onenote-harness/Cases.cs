namespace OneNoteHarness;

// A writer-neutral test case: the notebook a writer should produce. Coordinates are OneNote layout units
// (half inches) so they pass straight through to OfficeIMO; ink points use the same units relative to the ink object.
public sealed class CaseSpec {
  public string Name { get; set; } = "";
  public string Description { get; set; } = "";
  public string Notebook { get; set; } = "Harness";
  public List<CaseSection> Sections { get; set; } = new();
}

public sealed class CaseSection {
  public string Name { get; set; } = "";
  // Section group path, outermost first. Empty for a top-level section.
  public List<string> Groups { get; set; } = new();
  public List<CasePage> Pages { get; set; } = new();
}

public sealed class CasePage {
  public string Title { get; set; } = "";
  public int Level { get; set; }
  public List<CaseContent> Content { get; set; } = new();
}

public sealed class CaseContent {
  // outline | list | table | ink | image
  public string Type { get; set; } = "outline";
  public double X { get; set; } = 1;
  public double Y { get; set; } = 2;
  public List<string> Paragraphs { get; set; } = new();
  public bool Ordered { get; set; }
  public List<List<string>> Rows { get; set; } = new();
  public List<CaseStroke> Strokes { get; set; } = new();
  // Image file relative to the case file.
  public string? File { get; set; }
}

public sealed class CaseStroke {
  public string Color { get; set; } = "#000000";
  public double Width { get; set; } = 0.04;
  public bool Highlighter { get; set; }
  // [x, y] or [x, y, pressure]
  public List<List<double>> Points { get; set; } = new();
}

public static class Cases {
  public static List<(string Path, CaseSpec Spec)> Load(string dir) =>
    Directory.GetFiles(dir, "*.json")
      .OrderBy(p => p, StringComparer.Ordinal)
      .Select(p => (p, Json.Read<CaseSpec>(p)))
      .ToList();

  // What every reader should report for a case.
  public static Probe Expected(CaseSpec spec) {
    var probe = new Probe { Reader = "expected", Source = spec.Name };
    foreach (var s in spec.Sections) {
      var ps = new ProbeSection { Path = s.Groups.Append(s.Name).ToList() };
      foreach (var p in s.Pages) {
        var pp = new ProbePage { Title = Norm.Text(p.Title), Level = p.Level };
        foreach (var c in p.Content) {
          switch (c.Type) {
            case "outline":
            case "list":
              pp.Texts.AddRange(c.Paragraphs.Select(Norm.Text).Where(t => t.Length > 0));
              break;
            case "table":
              pp.Tables.Add(c.Rows.Select(r => r.Select(Norm.Text).ToList()).ToList());
              break;
            case "ink":
              pp.InkObjects++;
              pp.InkStrokes = (pp.InkStrokes ?? 0) + c.Strokes.Count;
              break;
            case "image":
              pp.Images++;
              break;
            default:
              throw new InvalidDataException($"unknown content type {c.Type}");
          }
        }
        ps.Pages.Add(pp);
      }
      probe.Sections.Add(ps);
    }
    return probe;
  }
}
