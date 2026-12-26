// Speedometer-style kernel: string work (M3-46). Pure JS,
// deterministic; the final value is the integer checksum
// the harness pins in baseline.tsv.
(function () {
  var parts = [];
  var i;
  for (i = 0; i < 600; i++) {
    parts.push("item-" + i + "-spiral-browser-engine");
  }
  var joined = parts.join(",");
  var upper = joined.toUpperCase();
  var pieces = upper.split(",");
  var replaced = joined.split("spiral").join("vortex");
  var hash = 0;
  var j;
  for (j = 0; j < replaced.length; j++) {
    hash = (hash * 31 + replaced.charCodeAt(j)) % 1000000007;
  }
  var sliceHash = 0;
  for (j = 0; j < pieces.length; j += 7) {
    sliceHash += pieces[j].length * (j + 1);
  }
  return (hash + sliceHash + joined.length + replaced.length) % 1000000007;
})();
