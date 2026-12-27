<?php
// An object only an earlier expression held is gone before the next one
// reads, writes, tests or unsets an element: 'D' comes before what the
// element's access prints. The key is the function's last variable, so the
// register after it is the first temporary, where the object was.
class D { function __destruct() { echo 'D'; } }
class A implements ArrayAccess
{
    function offsetExists($k): bool { echo 'e'; return true; }
    function offsetGet($k): mixed { echo 'g'; return 1; }
    function offsetSet($k, $v): void { echo 's'; }
    function offsetUnset($k): void { echo 'u'; }
}

$tests = [
    'read' => function ($a, $k) { if (new D) {} return $a[$k]; },
    'isset' => function ($a, $k) { if (new D) {} return isset($a[$k]); },
    'isset, a branch' => function ($a, $k) { if (new D) {} if (isset($a[$k])) { return 'set'; } return 'unset'; },
    'write' => function ($a, $k) { if (new D) {} $a[$k] = 1; },
    'write, read' => function ($a, $k) { if (new D) {} return $a[$k] = 1; },
    'compound' => function ($a, $k) { if (new D) {} $a[$k] .= 'x'; },
    'increment' => function ($a, $k) { if (new D) {} $a[$k]++; },
    'unset' => function ($a, $k) { if (new D) {} unset($a[$k]); },
];
// 'w': the deprecation of a float key that is not whole.
set_error_handler(function ($no, $message) { echo 'w'; return true; });
foreach ($tests as $name => $test) {
    echo "$name: ";
    if ($name != 'increment') $test(new A, 0);
    echo ' ';
    for ($i = 0; $i < 3; $i++) $test([1, 2, 3], 1.5);
    echo "\n";
}
function reference($r, $a, $k) { if (new D) {} $r = &$a[$k]; }
function bound($r, $a, $k) { if (new D) {} $a[$k] = &$r; }
function append($a, $k) { if (new D) {} $a[$k][] = 1; }
function two($a, $k) { if (new D) {} $a[$k][$k] = 1; }
echo 'reference: ', reference(null, [1, 2], 1.5), "\nbound: ", bound(1, [1, 2], 1.5), "\nappend: ", append([], 1.5), "\ntwo: ", two([], 1.5);
echo "\n";

// The same where the key makes an object of its own ('p'), and where a
// reference is made or passed ('o', 'k': the object's and the key's calls;
// 'c': the callee): the earlier object ('t') goes first.
class T
{
    function __construct(public $id) {}
    function __destruct() { echo $this->id; }
    function __toString() { return $this->id; }
}
class O { public $p = []; public $s = 1; }
class S { static $q = []; static $s = 1; }
function o($o) { echo 'o'; return $o; }
function k($k) { echo 'k'; return $k; }
function by(&$x) { echo 'c'; }
$statements = [
    '$r = &$o->p[(new T("p"))->id];',
    '$r = &$o->p[$k][(new T("p"))->id];',
    '$r = &$o->p[(string)new T("p")];',
    '$r = &$o->p[(new T("p"))->id][];',
    '$r = &$z[$k][(new T("p"))->id];',
    '$r = &S::$q[(new T("p"))->id];',
    '$o->p[$k][(new T("p"))->id] = 1;',
    'unset($o->p[$k][(new T("p"))->id]);',
    '$r = &o($o)->p[k("x")];',
    '$r = &o($o)->s;',
    '$r = &S::$s;',
    'by($o->p[(new T("p"))->id]);',
    'by($z[$k][k("x")]);',
    'by(S::$q[k("x")]);',
    'by(o($o)->s);',
    'foreach (o($o)->p as &$v) {}',
];
foreach ($statements as $statement) {
    echo $statement;
    foreach (['new T("t")', '1 === new T("t")', '1 === (1 === new T("t"))'] as $before) {
        S::$q = [];
        $f = eval("return function (\$o, \$z, \$k) { if ($before) {} $statement echo '.'; };");
        echo ' ', $f(new O, ['x' => []], 'x');
    }
    echo "\n";
}
