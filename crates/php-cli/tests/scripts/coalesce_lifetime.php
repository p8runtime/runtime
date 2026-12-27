<?php
// An object only an earlier expression held ('c') is gone before what
// comes next runs ('n', 'x'), also when that ends in a `??`, whose result
// goes to the register the object was in: `??` writes it only when its
// left side is set, and reads nothing there when it is not.
class D { public $id; function __construct($i) { $this->id = $i; } function __destruct() { echo $this->id; } }
function n($x) { echo 'n'; return $x; }
$tests = [
    'left set' => function ($a, $k) { if (new D('c')) {} $b = n($a) ?? 1; },
    'left set by key' => function ($a, $k) { if (new D('c')) {} $b = $a[n($k)] ?? 1; },
    'left not set' => function ($a, $k) { if (new D('c')) {} $b = $a[n(9)] ?? n(1); },
    'chain' => function ($a, $k) { if (new D('c')) {} return $a[n(9)] ?? $a[n(8)] ?? n(1); },
    'call' => function ($a, $k) { if (new D('c')) {} $b = n(n($a))[$k] ?? n(1); },
    'assignment' => function ($a, $k) { if (new D('c')) {} $a['none'] ??= n(1); },
    'empty' => function ($a, $k) { if (new D('c')) {} return empty($a[n($k)]) ? 'E' : 'F'; },
    'empty, not set' => function ($a, $k) { if (new D('c')) {} return empty($a[n(9)]) ? 'E' : 'F'; },
    'loop' => function ($a, $k) { for ($i = 0; $i < 2; $i++) { if (new D('c')) {} n(1); $b = $a[$k] ?? 1; } },
    'finally' => function ($a, $k) { try { if (new D('c')) {} echo 'x'; } finally { $b = $a[$k] ?? 1; } },
    'finally, a key' => function ($a, $k) { try { if (new D('c') && isset($a[(new D('p'))->id][$k])) {} } finally { $b = $a[$k] ?? 1; } },
    'an object kept' => function ($a, $k) { $b = $a['o'] ?? new D('q'); echo 'x'; $b = $a['none'] ?? new D('q'); echo 'x'; },
];
foreach ($tests as $name => $test) {
    echo "$name: ", $test(['x' => 'str', 'o' => new D('o')], 'x'), "\n";
}
