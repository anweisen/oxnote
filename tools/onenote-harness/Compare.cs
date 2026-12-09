namespace OneNoteHarness;

public static class Compare {
  // Differences between a reader's probe and the reference. Empty means equal.
  public static List<string> Diff(Probe reference, Probe actual) {
    var d = new List<string>();
    foreach (var e in actual.Errors) d.Add($"error: {e}");
    var refPaths = reference.Sections.Select(s => string.Join("/", s.Path)).ToList();
    var actPaths = actual.Sections.Select(s => string.Join("/", s.Path)).ToList();
    if (!refPaths.SequenceEqual(actPaths)) d.Add($"sections: expected [{string.Join(", ", refPaths)}], got [{string.Join(", ", actPaths)}]");

    foreach (var rs in reference.Sections) {
      var key = string.Join("/", rs.Path);
      var s = actual.Sections.FirstOrDefault(x => string.Join("/", x.Path) == key);
      if (s is null) continue;
      if (rs.Pages.Count != s.Pages.Count) d.Add($"{key}: {rs.Pages.Count} pages expected, got {s.Pages.Count}");
      for (int i = 0; i < Math.Min(rs.Pages.Count, s.Pages.Count); i++) Page(d, $"{key}#{i}", rs.Pages[i], s.Pages[i]);
    }
    return d;
  }

  static void Page(List<string> d, string at, ProbePage r, ProbePage a) {
    if (r.Title != a.Title) d.Add($"{at} title: expected '{r.Title}', got '{a.Title}'");
    if (r.Level != a.Level) d.Add($"{at} level: expected {r.Level}, got {a.Level}");
    if (!r.Texts.SequenceEqual(a.Texts)) d.Add($"{at} texts: expected {Show(r.Texts)}, got {Show(a.Texts)}");
    var rt = r.Tables.Select(TableKey).ToList();
    var atb = a.Tables.Select(TableKey).ToList();
    if (!rt.SequenceEqual(atb)) d.Add($"{at} tables: expected {Show(rt)}, got {Show(atb)}");
    if (r.Images != a.Images) d.Add($"{at} images: expected {r.Images}, got {a.Images}");
    if (r.Files != a.Files) d.Add($"{at} files: expected {r.Files}, got {a.Files}");
    if ((r.InkObjects > 0) != (a.InkObjects > 0)) d.Add($"{at} ink: expected {r.InkObjects} objects, got {a.InkObjects}");
    if (r.InkStrokes is { } rs && a.InkStrokes is { } st && rs != st) d.Add($"{at} ink strokes: expected {rs}, got {st}");
    Rects(d, at, "image", r.ImageRects, a.ImageRects);
    Rects(d, at, "ink", r.InkRects, a.InkRects);
  }

  // Pairs each expected rect with the untaken actual rect nearest by position (so a size the reader could not tell
  // does not steal a neighbour's partner); reports pairs more than 1 pt apart in any coordinate and rects left without
  // a partner. Compared only when both readers can tell.
  static void Rects(List<string> d, string at, string kind, List<double[]>? expected, List<double[]>? actual) {
    if (expected is null || actual is null) return;
    var left = actual.ToList();
    for (int i = 0; i < expected.Count; i++) {
      var e = expected[i];
      var n = left.MinBy(x => (x[0] - e[0]) * (x[0] - e[0]) + (x[1] - e[1]) * (x[1] - e[1]));
      if (n is null) {
        d.Add($"{at} {kind} rect {i}: expected {Rect(e)}, no rect left");
        continue;
      }
      left.Remove(n);
      if (Enumerable.Range(0, 4).Any(k => Math.Abs(n[k] - e[k]) > 1))
        d.Add($"{at} {kind} rect {i}: expected {Rect(e)}, nearest {Rect(n)} ({Norm.F(n[0] - e[0])}, {Norm.F(n[1] - e[1])})");
    }
    foreach (var x in left) d.Add($"{at} {kind} rect: unexpected {Rect(x)}");
  }

  static string Rect(double[] r) => "[" + string.Join(",", r.Select(Norm.F)) + "]";

  static string TableKey(List<List<string>> t) => string.Join(" / ", t.Select(r => string.Join(" | ", r)));

  static string Show(IEnumerable<string> xs) => "[" + string.Join(", ", xs.Select(x => $"'{x}'")) + "]";
}
