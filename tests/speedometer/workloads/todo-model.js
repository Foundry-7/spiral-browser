// Speedometer-style kernel: TodoMVC-shaped pure model
// (M3-46; the model half of a todo app, no DOM). Pure JS,
// deterministic; the final value is the integer checksum
// the harness pins in baseline.tsv.
(function () {
  var todos = [];
  var nextId = 1;
  function add(title) {
    todos.push({ id: nextId, title: title, completed: false });
    nextId += 1;
  }
  function toggle(id) {
    for (var i = 0; i < todos.length; i++) {
      if (todos[i].id === id) { todos[i].completed = !todos[i].completed; }
    }
  }
  function countActive() {
    var n = 0;
    for (var i = 0; i < todos.length; i++) { if (!todos[i].completed) { n += 1; } }
    return n;
  }
  function countCompleted() {
    var n = 0;
    for (var i = 0; i < todos.length; i++) { if (todos[i].completed) { n += 1; } }
    return n;
  }
  var round, i, checksum = 0;
  for (round = 0; round < 30; round++) {
    todos = [];
    nextId = 1;
    for (i = 0; i < 300; i++) { add("task " + round + "-" + i); }
    for (i = 1; i <= 300; i += 3) { toggle(i); }
    checksum += countActive() * 1000 + countCompleted();
    for (i = 0; i < todos.length; i++) {
      checksum += todos[i].title.length * todos[i].id;
    }
  }
  return checksum % 1000000007;
})();
