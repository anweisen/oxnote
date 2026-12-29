// The contract files of oxnote-editor, which run through the page as they do through the desktop.
const fs = require("fs");
const path = require("path");

const read = (name) =>
  JSON.parse(fs.readFileSync(path.join(__dirname, `../../crates/oxnote-editor/contracts/${name}.json`), "utf8"));
// what a browser does not report, as `capability.rs` has it
const { web } = read("missing");

// the cases of a file, without those that need what a browser does not report
exports.contract = (name) =>
  read(name).cases.filter((c) => {
    const why = c.needs?.map((need) => web[need]).find(Boolean);
    if (why) console.log(`  not in a browser: "${c.name}": ${why}`);
    return !why;
  });
