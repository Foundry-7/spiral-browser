// Test262 harness stub for the Vortex smoke runner (task M1-02).
//
// Authored for this harness (not vendored upstream): provides the
// assert/$DONE surface that upstream tests include via assert.js,
// sta.js and compareArray.js. The behaviour mirrors upstream
// harness/assert.js and harness/sta.js so vendored tests grade the
// same way under a complete engine.
//
// Vortex today cannot parse function declarations and cannot
// execute calls (only console.log excepted), so tests graded with
// this prelude fail at the prelude parse today. That is the
// engine's current recorded state, not a harness shortcut: the
// stub is valid JavaScript for when Vortex grows functions, and
// the failure reason names the engine's parse error verbatim.
// See the crate docs in src/lib.rs for the full grading limits.

function Test262Error(message) {
  if (!(this instanceof Test262Error)) {
    return new Test262Error(message);
  }
  this.message = message || "";
}

Test262Error.prototype.toString = function () {
  return "Test262Error: " + this.message;
};

function $DONE(error) {
  if (error) {
    throw error;
  }
}

function $DONOTEVALUATE() {
  throw "Test262: This statement should not be evaluated.";
}

function assert(condition, message) {
  if (condition === true) {
    return;
  }
  if (message === undefined) {
    message = "Expected true but got false";
  }
  throw new Test262Error(message);
}

assert.sameValue = function (actual, expected, message) {
  var pass = actual === expected || (actual !== actual && expected !== expected);
  if (!pass) {
    assert(false, message || "Expected SameValue to be true");
  }
};

assert.notSameValue = function (actual, unexpected, message) {
  var pass = actual === unexpected || (actual !== actual && unexpected !== unexpected);
  if (pass) {
    assert(false, message || "Expected SameValue to be false");
  }
};

assert.throws = function (expectedErrorConstructor, func, message) {
  var caught = null;
  var threw = false;
  try {
    func();
  } catch (e) {
    threw = true;
    caught = e;
  }
  if (!threw) {
    assert(false, message || "Expected an exception but none was thrown");
  }
  if (!caught || caught.constructor !== expectedErrorConstructor) {
    assert(false, message || "Thrown error constructor did not match expectation");
  }
};

function compareArray(actual, expected) {
  if (actual.length !== expected.length) {
    return false;
  }
  for (var i = 0; i < actual.length; i++) {
    if (actual[i] !== expected[i]) {
      return false;
    }
  }
  return true;
}

assert.compareArray = function (actual, expected, message) {
  if (!compareArray(actual, expected)) {
    assert(false, message || "Arrays did not compare equal");
  }
};
