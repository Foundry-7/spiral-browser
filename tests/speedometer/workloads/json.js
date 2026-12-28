// Speedometer-style kernel: JSON work (M3-46). Pure JS,
// deterministic; the final value is the integer checksum
// the harness pins in baseline.tsv.
(function () {
  var rows = [];
  var i, j;
  for (i = 0; i < 400; i++) {
    var cells = [];
    for (j = 0; j < 12; j++) {
      cells.push({ idx: i * 12 + j, value: (i * 31 + j * 17) % 1000, label: "cell-" + j });
    }
    rows.push({ id: i, cells: cells, active: i % 3 === 0 });
  }
  var doc = { rows: rows, meta: { version: 2, generated: "speedometer-kernel" } };
  var text = JSON.stringify(doc);
  var back = JSON.parse(text);
  var sum = 0;
  var active = 0;
  for (i = 0; i < back.rows.length; i++) {
    if (back.rows[i].active) { active += 1; }
    for (j = 0; j < back.rows[i].cells.length; j++) {
      sum += back.rows[i].cells[j].value * (j + 1);
    }
  }
  var roundTrip = JSON.stringify(back).length;
  return (sum % 1000000007) + active * 100000 + roundTrip;
})();
