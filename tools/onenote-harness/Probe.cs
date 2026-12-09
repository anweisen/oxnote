using System.Globalization;
using System.Text;
using System.Text.Json;
using System.Text.Json.Serialization;
using System.Text.RegularExpressions;

namespace OneNoteHarness;

// Reader-neutral summary of a notebook. Every reader (oxnote, OfficeIMO, OneNote via COM) emits this shape so the
// harness can compare them. The schema is documented in README.md and mirrored by `oxnote probe` in Rust.
public sealed class Probe {
  public string Reader { get; set; } = "";
  public string Source { get; set; } = "";
  public List<ProbeSection> Sections { get; set; } = new();
  public List<string> Errors { get; set; } = new();
  public List<string> Notes { get; set; } = new();
}

public sealed class ProbeSection {
  public List<string> Path { get; set; } = new();
  public List<ProbePage> Pages { get; set; } = new();
}

public sealed class ProbePage {
  public string Title { get; set; } = "";
  public int Level { get; set; }
  public List<string> Texts { get; set; } = new();
  public List<List<List<string>>> Tables { get; set; } = new();
  public int Images { get; set; }
  public int Files { get; set; }
  public int InkObjects { get; set; }
  // Null when the reader cannot count strokes (OneNote's page XML only exposes ink objects).
  public int? InkStrokes { get; set; }
  // Only oxnote reports these (strokes with pressure, fit-to-curve strokes); never compared.
  public int? InkPressureStrokes { get; set; }
  public int? InkCurveStrokes { get; set; }
  // [x, y, w, h] in pt of images and ink drawings placed directly on the page; null when the reader cannot tell.
  public List<double[]>? ImageRects { get; set; }
  public List<double[]>? InkRects { get; set; }
}

public static class Json {
  public static readonly JsonSerializerOptions Options = new() {
    PropertyNamingPolicy = JsonNamingPolicy.SnakeCaseLower,
    WriteIndented = true,
    DefaultIgnoreCondition = JsonIgnoreCondition.Never,
    ReadCommentHandling = JsonCommentHandling.Skip,
    AllowTrailingCommas = true,
  };

  public static void Write<T>(string path, T value) {
    Directory.CreateDirectory(System.IO.Path.GetDirectoryName(System.IO.Path.GetFullPath(path))!);
    File.WriteAllText(path, JsonSerializer.Serialize(value, Options) + "\n", new UTF8Encoding(false));
  }

  public static T Read<T>(string path) =>
    JsonSerializer.Deserialize<T>(File.ReadAllText(path), Options) ?? throw new InvalidDataException(path);
}

public static class Norm {
  static readonly Regex Space = new(@"\s+", RegexOptions.Compiled);

  public static string Text(string? s) {
    if (s is null) return "";
    s = s.Replace(' ', ' ').Replace("​", "").Normalize(NormalizationForm.FormC);
    return Space.Replace(s, " ").Trim();
  }

  public static string F(double v) => v.ToString("0.###", CultureInfo.InvariantCulture);
}
