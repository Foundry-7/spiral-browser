// Speedometer-style kernel: array work (M3-46). Pure JS,
// deterministic; the final value is the integer checksum
// the harness pins in baseline.tsv.
(function () {
  var seed = 987654321;
  function rand() {
    seed = (seed * 1103515245 + 12345) % 2147483648;
    return seed;
  }
  var data = [];
  var i;
  for (i = 0; i < 1000; i++) { data.push(rand() % 10000); }
  var mapped = data.map(function (n) { return n * 3 + 1; });
  var filtered = mapped.filter(function (n) { return n % 7 === 0; });
  var total = filtered.reduce(function (a, n) { return a + n; }, 0);
  var sorted = data.slice(0);
  sorted.sort(function (a, b) { return a - b; });
  var head = 0;
  for (i = 0; i < 100; i++) { head += sorted[i] * (i + 1); }
  var tail = 0;
  for (i = sorted.length - 100; i < sorted.length; i++) { tail += sorted[i]; }
  return (total % 1000000007) + (head % 1000000007) + (tail % 1000000007);
})();
