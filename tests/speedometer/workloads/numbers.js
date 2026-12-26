// Speedometer-style kernel: numeric work (M3-46). Pure JS,
// deterministic; the final value is the integer checksum
// the harness pins in baseline.tsv.
(function () {
  var seed = 22222;
  function rand() {
    seed = (seed * 1103515245 + 12345) % 2147483648;
    return seed;
  }
  var sum = 0;
  var i, x;
  for (i = 0; i < 20000; i++) {
    x = rand() % 1000;
    sum += (x * x) % 997 + Math.floor(x / 7);
  }
  // Memoised Fibonacci (recursion + object table).
  var memo = {};
  function fib(n) {
    if (n < 2) { return n; }
    if (memo[n] !== undefined) { return memo[n]; }
    var v = fib(n - 1) + fib(n - 2);
    memo[n] = v;
    return v;
  }
  var fsum = 0;
  for (i = 0; i <= 24; i++) { fsum += fib(i); }
  // Floating-point mix folded back to an integer.
  var acc = 0;
  for (i = 0; i < 5000; i++) {
    acc += Math.sin(i % 360) * Math.cos(i % 180) + Math.sqrt(i + 1);
  }
  return (sum % 1000000007) + (fsum % 1000000007) + Math.round(acc * 1000) % 1000000007;
})();
