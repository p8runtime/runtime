<?php
// Comparing values that contain themselves: PHP's Error, wherever values are compared; and values that are
// deep, or hold one thing twice, which are compared to the end.
class N { public $n; public $v; }
function ring($v = 1) { $a = [$v]; $a[1] = &$a; return $a; }
function loop($v = 1) { $o = new N; $o->n = $o; $o->v = $v; return $o; }
function says($what, $f) { try { $r = json_encode($f()); } catch (Throwable $e) { $r = get_class($e) . ': ' . $e->getMessage(); } echo "$what: $r\n"; }
$a = ring(); $b = ring(); $x = loop(); $y = loop();
foreach (['arrays' => [$a, $b], 'objects' => [$x, $y], 'inside' => [[$x], [$y]], 'array, itself' => [$a, $a], 'object, itself' => [$x, $x], 'differ first' => [ring(1), ring(2)]] as $what => [$p, $q]) {
    says("$what ==", fn() => $p == $q);
    says("$what ===", fn() => $p === $q);
    says("$what <=>", fn() => $p <=> $q);
    says("$what <", fn() => $p < $q);
}
says('in_array', fn() => in_array($a, [1, $b]));
says('in_array, strict', fn() => in_array($a, [1, $b], true));
says('in_array, objects', fn() => in_array($x, [$y]));
says('array_search', fn() => array_search($x, [null, $y]));
says('array_keys', fn() => array_keys([$y], $x));
says('max', fn() => is_array(max($a, $b)));
says('min', fn() => min([$x, $y]) instanceof N);
says('sort', function () use ($a, $b) { $l = [$a, $b]; return sort($l); });
says('sort, objects', function () use ($x, $y) { $l = [$x, $y]; return sort($l); });
says('array_unique', fn() => count(array_unique([$x, $y], SORT_REGULAR)));
says('switch', function () use ($x, $y) { switch ($x) { case $y: return 'same'; default: return 'other'; } });
says('match', fn() => match (true) { $a === $b => 'same', default => 'other' });
says('SplMinHeap', function () use ($x, $y) { $h = new SplMinHeap; $h->insert($x); $h->insert($y); return count($h); });
says('after them', fn() => [[1, [2]] == [1, [2]], [1, [2]] === [1, [2]], [1, [2]] <=> [1, [3]]]);
function deep($n, $end) { $a = $end; for ($i = 0; $i < $n; $i++) $a = [$a]; return $a; }
says('1000 levels', fn() => [deep(1000, 1) == deep(1000, 1), deep(1000, 1) === deep(1000, 1), deep(1000, 1) <=> deep(1000, 2), deep(1000, 1) === deep(1000, '1')]);
$twice = [1, 2]; $o = loop(3); $o->n = null;
says('one thing twice', fn() => [[$twice, $twice, [$twice]] == [[1, 2], [1, 2], [[1, 2]]], [$twice, $twice] === [[1, 2], [1, 2]], [$o, $o, [$o]] == [clone $o, clone $o, [clone $o]]]);
