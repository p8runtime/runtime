<?php
// A compound assignment to an element writes through the reference the
// element holds, as `=`, `++`, `[]` and `??=` do (#635).
$x = 1; $a = [&$x]; $r = $a[0] += 5; var_dump($x, $a[0], $r);
foreach (['+=', '-=', '*=', '/=', '%=', '**=', '.=', '&=', '|=', '^=', '<<=', '>>='] as $op) {
    $x = 12; $a = ['k' => &$x]; eval("\$a['k'] $op 5;"); echo $op, ' ', json_encode([$x, $a]), "\n";
}
$s = 'a'; $a = [[&$s]]; $a[0][0] .= 'b'; $k = 0; $a[$k][$k] .= 'c'; var_dump($s);
class P { public $a = []; static $s = []; public array $typed = []; }
$o = new P; $y = 1; $o->a['k'] = &$y; $o->a['k'] += 10; var_dump($y);
$o->a['d']['e'] = &$y; $o->a['d']['e'] *= 2; var_dump($y);
P::$s['k'] = &$y; P::$s['k'] -= 1; var_dump($y);
$o->typed[0] = &$y; $o->typed[0] .= 'z'; var_dump($y);
function add(&...$v) { $v[0] .= '!'; $v[1] += 1; }
$m = 'm'; $n = 1; add($m, $n); var_dump($m, $n);
function loop(array $rows) { $t = 0; $sum = ['t' => &$t]; foreach ($rows as $r) $sum['t'] += $r; return $t; }
var_dump(loop([1, 2, 3.5]));
function g() { global $z; $all = [&$z]; $all[0] += 7; } $z = 1; g(); var_dump($z);
$b = [1]; $c = &$b[0]; $copy = $b; $copy[0] += 1; var_dump($b, $c);
$b = [1, 2]; $plain = $b; $plain[0] += 1; var_dump($b[0], $plain[0]);
$n = 1; $a = [&$n]; try { $a[0] %= 0; } catch (DivisionByZeroError $e) { echo $e->getMessage(), "\n"; } var_dump($n);
$n = null; $a = [&$n]; $a[0] .= 'made'; var_dump($n);
$arr = [1]; $a = [&$arr]; $a[0] += [5 => 6]; var_dump($arr);
class T { public int $i = 1; } $t = new T; $a = [&$t->i]; $a[0] += 4; var_dump($t->i);
