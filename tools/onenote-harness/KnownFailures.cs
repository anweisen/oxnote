namespace OneNoteHarness;

// Accepted failures, keyed "case/reader" or "real:<notebook>/<column>", each with the reason. Keeps CI green on known
// gaps while still failing on regressions and on fixes that forgot to remove their entry.
public sealed class KnownFailures {
  public static readonly KnownFailures None = new(new Dictionary<string, string>());

  readonly Dictionary<string, string> entries;

  KnownFailures(Dictionary<string, string> entries) => this.entries = entries;

  public static KnownFailures Load(string path) =>
    File.Exists(path) ? new(Json.Read<Dictionary<string, string>>(path)) : None;

  public (string Cell, bool Ok) Verdict(string key, int differences) {
    bool known = entries.ContainsKey(key);
    return (differences > 0, known) switch {
      (false, false) => ("ok", true),
      (true, true) => ("xfail", true),
      (false, true) => ("XPASS: remove from known-failures.json", false),
      (true, false) => ($"FAIL {differences}", false),
    };
  }
}
