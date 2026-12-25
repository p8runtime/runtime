<?php
// How deep unserialize() reads: unserialize_max_depth, its max_depth option, and what it says past them.
class P { public $a; }
class W { public $a; function __wakeup() { echo 'wakeup '; } }
class U { public $d; function __unserialize(array $d): void { $this->d = $d; echo 'unserialize '; } }
function levels($v) { $n = 0; while (is_array($v) || is_object($v)) { $n++; if ($v instanceof U) $v = $v->d; $v = is_array($v) ? reset($v) : $v->a; } return $n; }
function lists($n, $in = 'i:1;') { return str_repeat('a:1:{i:0;', $n) . $in . str_repeat('}', $n); }
function objects($c, $n) { return str_repeat('O:1:"' . $c . '":1:{s:1:"a";', $n) . 'i:1;' . str_repeat('}', $n); }
set_error_handler(function ($no, $text) { echo "[$no $text] "; return true; });
function check($what, $data, ...$options) {
    try { $r = unserialize($data, ...$options); echo "$what: ", $r === false ? 'false' : levels($r), "\n"; } catch (Throwable $e) { echo "$what: ", get_class($e), ': ', $e->getMessage(), "\n"; }
}
foreach ([4095, 4096, 4097, 700000] as $n) check("$n lists", lists($n));
foreach ([4096, 4097, 300000] as $n) check("$n objects", objects('P', $n));
check('4097 wakeups', objects('W', 4097));
check('a reference past it', 'a:2:{i:0;' . lists(4096) . 'i:1;R:2;}');
check('a reference before it', 'a:2:{i:0;' . lists(4095) . 'i:1;R:2;}');
check('not whole', str_repeat('a:1:{i:0;', 4097));
check('not whole, not deep', str_repeat('a:1:{i:0;', 5));
check('side by side', 'a:3:{i:0;' . lists(4095) . 'i:1;' . lists(4095) . 'i:2;' . lists(4095) . '}');
check('second too deep', 'a:2:{i:0;' . lists(4095) . 'i:1;' . lists(4096) . '}');
check('a scalar', 'i:1;', ['max_depth' => 1]);
foreach ([0, 1, 2, 3, 5000] as $max) { check("max_depth $max, 2 levels", lists(2), ['max_depth' => $max]); check("max_depth $max, 4097 levels", lists(4097), ['max_depth' => $max]); }
check('max_depth 1, wakeups', objects('W', 2), ['max_depth' => 1]);
check('max_depth 2, wakeups', objects('W', 2), ['max_depth' => 2]);
check('max_depth 1, unserialize', 'O:1:"U":1:{s:1:"a";a:0:{}}', ['max_depth' => 1]);
check('max_depth 2, unserialize', 'O:1:"U":1:{s:1:"a";i:1;}', ['max_depth' => 2]);
foreach (['1', 1.0, null, true, [], -1, PHP_INT_MIN] as $max) check('max_depth ' . json_encode($max), lists(2), ['max_depth' => $max]);
foreach ([1, null, 'P', [1], [[]], [''], ['a b'], ['p'], true, false] as $classes) {
    try { echo 'allowed_classes ', json_encode($classes), ': ', get_class(unserialize(objects('P', 1), ['allowed_classes' => $classes])), "\n"; } catch (Throwable $e) { echo get_class($e), ': ', $e->getMessage(), "\n"; }
}
foreach (['0', '1', '2', '-1', '3K'] as $max) { ini_set('unserialize_max_depth', $max); check("setting $max, 2 levels", lists(2)); check("setting $max, 3 levels", lists(3)); }
ini_set('unserialize_max_depth', '2');
check('the option before the setting', lists(3), ['max_depth' => 3]);
class N { public $a; function __unserialize(array $d): void { check('inside', lists(3)); check('inside, option', lists(3), ['max_depth' => 3]); check('inside again', lists(2)); } }
check('nested', 'O:1:"N":0:{}');
$s = new SplObjectStorage; $s[new P] = lists(1); $s = serialize($s); check('SplObjectStorage', $s, ['max_depth' => 10]); check('SplObjectStorage, 2', $s, ['max_depth' => 2]);
// Lengths and counts that are none.
restore_error_handler();
ini_set('unserialize_max_depth', '4096');
foreach (['s:-5:"a";', 's:-1:"a";', 's:9223372036854775807:"a";', 's:18446744073709551615:"a";', 'a:1:{s:-3:"a";i:1;}', 'O:-1:"P":0:{}', 'O:1:"P":-1:{}', 'E:-2:"P:A";', 's:2:"a";', 'a:1:{i:0;s:-9:"abc";}'] as $data) {
    echo $data, ' ', @unserialize($data) === false ? 'false' : 'a value', "\n";
}
