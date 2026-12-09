using System.Xml.Linq;

namespace OneNoteHarness;

// `selftest`: checks the harness's own comparison and parsing logic on hand-built probes and inline page XML, without
// OneNote, OfficeIMO files or a test framework. CI's fast tier runs it.
public static class SelfTest {
  static int failures;

  public static int Run() {
    failures = 0;
    RectsCompare();
    RectsPairByPosition();
    RectsNullSide();
    OraclePageRects();
    StaleOxnote();
    Console.WriteLine(failures == 0 ? "selftest: ok" : $"selftest: {failures} failed");
    return failures == 0 ? 0 : 1;
  }

  static void Check(string name, bool ok, string detail = "") {
    if (ok) return;
    failures++;
    Console.WriteLine($"FAIL {name} {detail}");
  }

  static void Lines(string name, List<string> got, params string[] expected) =>
    Check(name, got.SequenceEqual(expected),
      $"\n  expected: {string.Join(" | ", expected)}\n  got:      {string.Join(" | ", got)}");

  static Probe One(List<double[]>? images, List<double[]>? ink = null) => new() {
    Sections = [new ProbeSection { Path = ["S"], Pages = [new ProbePage { ImageRects = images, InkRects = ink }] }],
  };

  static void RectsCompare() {
    var r = One([[36, 86.4, 320, 240]], [[10, 10, 5, 5]]);
    Lines("equal rects", Compare.Diff(r, One([[36, 86.4, 320, 240]], [[10, 10, 5, 5]])));
    Lines("within 1 pt", Compare.Diff(r, One([[36.9, 85.5, 320.9, 239.1]], [[10, 10, 5, 5]])));
    Lines("1.5 pt off", Compare.Diff(r, One([[37.5, 86.4, 320, 240]], [[10, 10, 5, 5]])),
      "S#0 image rect 0: expected [36,86.4,320,240], nearest [37.5,86.4,320,240] (1.5, 0)");
    Lines("size off", Compare.Diff(r, One([[36, 86.4, 300, 240]], [[10, 10, 5, 5]])),
      "S#0 image rect 0: expected [36,86.4,320,240], nearest [36,86.4,300,240] (0, 0)");
    Lines("missing and extra", Compare.Diff(r, One([], [[10, 10, 5, 5], [50, 60, 1, 2]])),
      "S#0 image rect 0: expected [36,86.4,320,240], no rect left",
      "S#0 ink rect: unexpected [50,60,1,2]");
  }

  static void RectsPairByPosition() {
    // A 0 x 0 image (no stored size) must not take the partner of the image at its own position.
    var r = One([[0, 0, 100, 100], [90, 0, 100, 100]]);
    Lines("pair by position", Compare.Diff(r, One([[0, 0, 0, 0], [90, 0, 100, 100]])),
      "S#0 image rect 0: expected [0,0,100,100], nearest [0,0,0,0] (0, 0)");
  }

  static void RectsNullSide() {
    var r = One([[36, 86.4, 320, 240]], [[1, 2, 3, 4]]);
    Lines("null actual", Compare.Diff(r, One(null)));
    Lines("null reference", Compare.Diff(One(null), r));
  }

  static void OraclePageRects() {
    var xml = """
      <one:Page xmlns:one="http://schemas.microsoft.com/office/onenote/2013/onenote" name="P" pageLevel="1">
        <one:Title><one:OE><one:T><![CDATA[P]]></one:T></one:OE></one:Title>
        <one:Outline>
          <one:Position x="36.0" y="40.0" z="0"/>
          <one:Size width="200.0" height="50.0"/>
          <one:OEChildren>
            <one:OE><one:Image format="png"><one:Size width="10.0" height="10.0"/></one:Image></one:OE>
            <one:OE><one:InkWord recognizedText="x"><one:Size width="5.0" height="5.0"/></one:InkWord></one:OE>
          </one:OEChildren>
        </one:Outline>
        <one:Image format="png">
          <one:Position x="36.0" y="86.4" z="1"/>
          <one:Size width="320.25" height="240.0"/>
        </one:Image>
        <one:InkDrawing>
          <one:Position x="40.5" y="300.0" z="2"/>
          <one:Size width="120.25" height="48.0"/>
        </one:InkDrawing>
      </one:Page>
      """;
    var pp = OneNoteOracle.PageProbe(XElement.Parse(xml));
    Check("oracle images", pp.Images == 2, $"{pp.Images}");
    Check("oracle ink objects", pp.InkObjects == 2, $"{pp.InkObjects}");
    Lines("oracle image rects", pp.ImageRects?.Select(Show).ToList() ?? ["null"], "36,86.4,320.25,240");
    Lines("oracle ink rects", pp.InkRects?.Select(Show).ToList() ?? ["null"], "40.5,300,120.25,48");
    var empty = OneNoteOracle.PageProbe(XElement.Parse(
      """<one:Page xmlns:one="http://schemas.microsoft.com/office/onenote/2013/onenote"/>"""));
    Check("oracle empty page has empty lists", empty.ImageRects is [] && empty.InkRects is []);
  }

  static void StaleOxnote() {
    var stale = One(null);
    Program.CheckOxnoteProbe(stale);
    Check("stale oxnote probe is an error", stale.Errors.Count == 1 && stale.Errors[0].Contains("cargo build"),
      string.Join(" | ", stale.Errors));
    var fresh = One([], []);
    Program.CheckOxnoteProbe(fresh);
    Check("current oxnote probe passes", fresh.Errors.Count == 0, string.Join(" | ", fresh.Errors));
  }

  static string Show(double[] r) => string.Join(",", r.Select(Norm.F));
}
