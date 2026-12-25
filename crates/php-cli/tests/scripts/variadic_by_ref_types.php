<?php
// A typed by-reference variadic converts the caller's variables, one by
// one and in order (#610); a refused one's trace shows those before it
// converted.
function bump(int &...$v) { foreach ($v as &$x) { $x++; } }
$x = "2"; $y = 3; $z = "4.0";
bump($x, $y, $z); var_dump($x, $y, $z);
function first(int &...$values) { $values[0]++; }
$x = "2"; first($x); var_dump($x);
function two(int &...$v) {}
$a = "1"; $b = "x"; $c = "3";
try { two($a, $b, $c); } catch (TypeError $e) { echo preg_replace('/, called.*/', '', $e->getMessage()), "\n"; }
var_dump($a, $b, $c);
function wide(float &...$f) { $f[1] = 9.5; }
$i = 1; $j = 2; wide($i, $j); var_dump($i, $j);
class S { function __toString() { return "str"; } }
function strs(string &...$s) { $s[1] = 'set'; }
$o = new S; $n = 5; strs($o, $n); var_dump($o, $n);
class M {
    function m($k, int &...$v) { $v[0]++; }
    static function s(int &...$v) { $v[0]++; }
    function __invoke(int &...$v) { $v[0]++; }
}
$q = "1"; (new M)->m(0, $q); var_dump($q);
$q = "2"; M::s($q); var_dump($q);
$q = "3"; (new M)($q); var_dump($q);
$q = "4"; $f = function (int &...$v) { $v[0]++; }; $f($q); var_dump($q);
$q = "5"; call_user_func_array('bump', [&$q]); var_dump($q);
$q = "6"; $r = &$q; bump($q, $r); var_dump($q, $r);
$u = ['k' => "7", 'l' => 1.0]; bump($u['k'], $u['l']); var_dump($u);
function by_value(int ...$v) {}
try { by_value("1", "2", "x"); } catch (TypeError $e) { var_dump($e->getTrace()[0]['args']); }
