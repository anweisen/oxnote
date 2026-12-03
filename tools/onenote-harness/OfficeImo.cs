using System.Buffers.Binary;
using OfficeIMO;
using OfficeIMO.Drawing;
using OfficeIMO.OneNote;

namespace OneNoteHarness;

public static class OfficeImoWriter {
  // Writes the case as a notebook directory `<outDir>/<notebook name>` and returns that path.
  public static string Write(CaseSpec spec, string caseDir, string outDir) {
    var notebook = new OneNoteNotebook { Name = spec.Notebook };
    foreach (var s in spec.Sections) {
      var section = OneNoteSection.Create();
      section.Name = s.Name;
      foreach (var p in s.Pages) section.Pages.Add(BuildPage(p, caseDir));
      Container(notebook, s.Groups).Add(section);
    }
    var target = Path.Combine(outDir, spec.Notebook);
    OneNoteNotebookWriter.Write(notebook, target);
    return target;
  }

  static IList<OneNoteSection> Container(OneNoteNotebook nb, List<string> groups) {
    IList<OneNoteSectionGroup> level = nb.SectionGroups;
    IList<OneNoteSection> sections = nb.Sections;
    foreach (var name in groups) {
      var g = level.FirstOrDefault(x => x.Name == name);
      if (g is null) {
        g = new OneNoteSectionGroup { Name = name };
        level.Add(g);
      }
      level = g.SectionGroups;
      sections = g.Sections;
    }
    return sections;
  }

  static OneNotePage BuildPage(CasePage p, string caseDir) {
    var page = new OneNotePage { Title = p.Title, Level = p.Level };
    foreach (var c in p.Content) {
      var layout = new OneNoteLayout { X = c.X, Y = c.Y };
      switch (c.Type) {
        case "outline":
        case "list": {
          var outline = new OneNoteOutline { Layout = layout };
          foreach (var text in c.Paragraphs) {
            var para = new OneNoteParagraph();
            if (c.Type == "list") para.List = new OneNoteListInfo { Ordered = c.Ordered, Level = 0 };
            para.Runs.Add(new OneNoteTextRun { Text = text });
            outline.Children.Add(para);
          }
          page.Outlines.Add(outline);
          break;
        }
        case "table": {
          var table = new OneNoteTable { BordersVisible = true };
          int cols = c.Rows.Max(r => r.Count);
          for (int i = 0; i < cols; i++) table.ColumnWidths.Add(4);
          foreach (var r in c.Rows) {
            var row = new OneNoteTableRow();
            foreach (var cell in r) {
              var tc = new OneNoteTableCell();
              var para = new OneNoteParagraph();
              para.Runs.Add(new OneNoteTextRun { Text = cell });
              tc.Content.Add(para);
              row.Cells.Add(tc);
            }
            table.Rows.Add(row);
          }
          var outline = new OneNoteOutline { Layout = layout };
          outline.Children.Add(table);
          page.Outlines.Add(outline);
          break;
        }
        case "ink": {
          var ink = new OneNoteInk { Layout = layout };
          foreach (var s in c.Strokes) {
            var stroke = new OfficeInkStroke {
              Color = OfficeColor.ParseHex(s.Color),
              Width = s.Width,
              Height = s.Width,
              IsHighlighter = s.Highlighter,
            };
            foreach (var pt in s.Points) stroke.AddPoint(pt[0], pt[1], pt.Count > 2 ? pt[2] : null);
            ink.Ink.Add(stroke);
          }
          page.DirectContent.Add(ink);
          break;
        }
        case "image": {
          var bytes = File.ReadAllBytes(Path.Combine(caseDir, c.File!));
          var (w, h) = PngSize(bytes);
          page.DirectContent.Add(new OneNoteImage {
            Layout = layout,
            FileName = Path.GetFileName(c.File),
            MediaType = "image/png",
            Payload = OneNoteBinaryPayload.FromBytes(bytes),
            // 96 px per inch, two half inches per inch.
            WidthHalfInches = w / 48.0,
            HeightHalfInches = h / 48.0,
          });
          break;
        }
        default:
          throw new InvalidDataException($"unknown content type {c.Type}");
      }
    }
    return page;
  }

  static (int W, int H) PngSize(byte[] b) {
    if (b.Length < 24 || b[1] != 'P' || b[2] != 'N' || b[3] != 'G') throw new InvalidDataException("not a PNG");
    return (BinaryPrimitives.ReadInt32BigEndian(b.AsSpan(16)), BinaryPrimitives.ReadInt32BigEndian(b.AsSpan(20)));
  }
}

public static class OfficeImoReader {
  public static Probe Read(string path) {
    var probe = new Probe { Reader = "officeimo", Source = path };
    try {
      OneNoteNotebook nb;
      if (File.Exists(path) && path.EndsWith(".one", StringComparison.OrdinalIgnoreCase)) {
        nb = new OneNoteNotebook { Name = Path.GetFileNameWithoutExtension(path) };
        nb.Sections.Add(OneNoteSection.Load(path, Unbounded().OneNoteOptions));
      } else if (path.EndsWith(".onepkg", StringComparison.OrdinalIgnoreCase)) {
        nb = OneNotePackageReader.Read(path, Unbounded());
      } else {
        nb = OneNoteNotebookReader.Read(TocPath(path), Unbounded());
      }
      foreach (var d in nb.Diagnostics) probe.Notes.Add($"diagnostic: {d}");
      Walk(probe, new List<string>(), nb.Sections, nb.SectionGroups);
    } catch (Exception e) {
      probe.Errors.Add($"{e.GetType().Name}: {e.Message}");
    }
    return probe;
  }

  // Real notebooks exceed OfficeIMO's 512 MB default input limit (a 1.5 GB section of images).
  public static OneNoteNotebookReaderOptions Unbounded() =>
    new() { OneNoteOptions = new OneNoteLoadOptions { MaxInputBytes = null } };

  // The root table of contents of a notebook directory (or the file itself).
  public static string TocPath(string path) {
    if (!Directory.Exists(path)) return path;
    var open = Path.Combine(path, "Open Notebook.onetoc2");
    if (File.Exists(open)) return open;
    var tocs = Directory.GetFiles(path, "*.onetoc2");
    return tocs.Length == 1 ? tocs[0] : throw new FileNotFoundException($"no single root .onetoc2 in {path}");
  }

  static void Walk(Probe probe, List<string> prefix, IList<OneNoteSection> sections, IList<OneNoteSectionGroup> groups) {
    foreach (var s in sections) {
      var ps = new ProbeSection { Path = prefix.Append(s.Name).ToList() };
      foreach (var p in s.Pages) ps.Pages.Add(PageProbe(p));
      probe.Sections.Add(ps);
    }
    foreach (var g in groups) Walk(probe, prefix.Append(g.Name).ToList(), g.Sections, g.SectionGroups);
  }

  static ProbePage PageProbe(OneNotePage p) {
    var pp = new ProbePage { Title = Norm.Text(p.Title), Level = p.Level };
    foreach (var o in p.Outlines) Element(pp, o, inTable: null);
    foreach (var e in p.DirectContent) Element(pp, e, inTable: null);
    return pp;
  }

  static void Element(ProbePage pp, OneNoteElement e, List<string>? inTable) {
    switch (e) {
      case OneNoteOutline o:
        foreach (var c in o.Children) Element(pp, c, inTable);
        break;
      case OneNoteParagraph para: {
        var text = Norm.Text(string.Concat(para.Runs.Select(r => r.Text)));
        if (inTable is not null) {
          if (text.Length > 0) inTable.Add(text);
        } else if (text.Length > 0) {
          pp.Texts.Add(text);
        }
        foreach (var c in para.Children) Element(pp, c, inTable);
        break;
      }
      case OneNoteTable t: {
        var rows = new List<List<string>>();
        foreach (var r in t.Rows) {
          var cells = new List<string>();
          foreach (var cell in r.Cells) {
            var parts = new List<string>();
            foreach (var c in cell.Content) Element(pp, c, parts);
            cells.Add(string.Join(" ", parts));
          }
          rows.Add(cells);
        }
        pp.Tables.Add(rows);
        break;
      }
      case OneNoteInk ink:
        pp.InkObjects++;
        pp.InkStrokes = (pp.InkStrokes ?? 0) + ink.Strokes.Count;
        break;
      case OneNoteImage:
        pp.Images++;
        break;
      case OneNoteEmbeddedFile:
      case OneNoteMedia:
        pp.Files++;
        break;
    }
  }
}
