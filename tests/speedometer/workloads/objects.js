// Speedometer-style kernel: object-graph work (M3-46).
// Pure JS, deterministic; the final value is the integer
// checksum the harness pins in baseline.tsv.
(function () {
  var nodes = [];
  var i, j;
  for (i = 0; i < 600; i++) {
    nodes.push({
      id: i,
      weight: (i * 37) % 101,
      depth: i % 7,
      children: [],
      label: "node-" + i
    });
  }
  for (i = 0; i < nodes.length; i++) {
    var a = nodes[i].children;
    a.push(nodes[(i * 3 + 1) % nodes.length]);
    a.push(nodes[(i * 5 + 2) % nodes.length]);
  }
  var sum = 0;
  var walks = 0;
  for (i = 0; i < nodes.length; i++) {
    var node = nodes[i];
    sum += node.weight * (node.depth + 1) + node.label.length;
    for (j = 0; j < node.children.length; j++) {
      sum += node.children[j].weight;
      walks += 1;
    }
  }
  // Repeated property-lookup rounds (shape-cache pressure).
  var acc = 0;
  var r;
  for (r = 0; r < 200; r++) {
    for (i = 0; i < nodes.length; i += 11) {
      acc += nodes[i].weight + nodes[i].children.length;
    }
  }
  return (sum % 1000000007) + (acc % 1000000007) + walks;
})();
