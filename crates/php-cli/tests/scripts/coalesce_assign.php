<?php
// `path ??= value` reads the path, then writes it: everything in the path that is not a plain variable is worked out once.
set_error_handler(function ($n, $m) { echo "[$m] "; return true; });
function k($x) { echo 'k', is_scalar($x) ? $x : gettype($x), ' '; return $x; }
function t($what, $f) { echo $what, ': '; try { $r = $f(); echo '=> ', json_encode($r), "\n"; } catch (Throwable $e) { echo get_class($e), ': ', $e->getMessage(), "\n"; } }
class O { public $p = []; public $q; public $o; public static $s = []; public static $t; }
class S { public $n; function __construct($n) { $this->n = $n; } function __toString() { echo "str$this->n "; return "$this->n"; } function __destruct() { echo "~$this->n "; } }
class AA implements ArrayAccess { public $d = []; public $null = false;
    function offsetExists($o): bool { echo 'exists(', json_encode($o), ') '; return isset($this->d[$o]) || $this->null; }
    function offsetGet($o): mixed { echo 'get(', json_encode($o), ') '; return $this->d[$o] ?? null; }
    function offsetSet($o, $v): void { echo 'set(', json_encode($o), ',', json_encode($v), ') '; $this->d[$o] = $v; }
    function offsetUnset($o): void { echo 'unset '; } }
class G { private $d = []; function __isset($n) { echo "isset($n) "; return isset($this->d[$n]); } function __get($n) { echo "get($n) "; return $this->d[$n] ?? null; } function __set($n, $v) { echo "set($n) "; $this->d[$n] = $v; } }
// One key.
t('++', function () { $i = 0; $b = []; $b[$i++] ??= 'v'; return [$i, $b]; });
t('++, set', function () { $i = 0; $b = ['w']; $b[$i++] ??= 'v'; return [$i, $b]; });
t('--, used by the value', function () { $i = 1; $b = []; $b[--$i] ??= $i; return [$i, $b]; });
t('call', function () { $b = []; $b[k('a')] ??= k(1); return $b; });
t('call, null there', function () { $b = ['a' => null]; $b[k('a')] ??= k(1); return $b; });
t('concatenation', function () { $n = 'x'; $b = []; $b["a$n"] ??= $n = 'y'; return $b; });
t('assignment', function () { $b = []; $b[$x = k('a')] ??= $x = 'b'; return [$b, $x]; });
t('constant', function () { $b = []; $b[PHP_INT_SIZE] ??= 1; $b[AA::class] ??= 2; return $b; });
t('float', function () { $b = []; $b[k(1.5)] ??= 1; return $b; });
t('null and bool', function () { $b = []; $b[k(null)] ??= 1; $b[k(true)] ??= 2; return $b; });
t('object', function () { $b = []; $b[new S(1)] ??= k(2); return $b; });
t('array', function () { $b = []; $b[k([])] ??= k(2); return $b; });
t('element of itself', function () { $b = ['x' => 'y']; $b[$b['x']] ??= 3; return $b; });
t('its element changes', function () { $b = ['x' => 'y']; $b[$b['x']] ??= $b['x'] = 'z'; return $b; });
// A key that is a variable is read when it is used.
t('variable', function () { $i = 1; $b = []; $b[$i] ??= $i = 5; return $b; });
t('variable by a call', function () { $i = 1; $b = []; $b[$i] ??= (function () use (&$i) { return $i = 7; })(); return $b; });
t('variable, then a change', function () { $i = 0; $b = []; $b[$i][$i++] ??= 'v'; return [$i, $b]; });
t('a change, then the variable', function () { $i = 0; $b = []; $b[$i++][$i] ??= 'v'; return [$i, $b]; });
// The value changes the key's variable another way; `??=` inside `??=`.
t('variable, unset', function () { $x = 'a'; $b = []; $b[$x] ??= (function () use (&$x) { $x = null; return 1; })(); $y = 'c'; $b[$y] ??= [1, eval('unset($y);')][0]; return $b; });
t('variable, made a reference', function () { $x = 'a'; $b = []; $b[$x] ??= [1, $r = &$x, $r = 'z'][0]; return [$b, $x]; });
t('variable, a reference before', function () { $x = 'a'; $r = &$x; $b = []; $b[$x] ??= $r = 'z'; return [$b, $x]; });
t('worked out, its variable unset', function () { $x = 'a'; $b = []; $b["$x!"] ??= [1, eval('unset($x);')][0]; return [$b, isset($x)]; });
t('inside each other', function () { $a = $b = []; $a[$k ??= k(1)] ??= $b[k(2)] ??= k(3); return [$a, $b, $k]; });
t('inside each other, set', function () { $a = [1 => 'x']; $b = [2 => 'y']; $a[$k ??= k(1)] ??= $b[k(2)] ??= k(3); $a[$b[k(2)] ??= k(4)] ??= $b[$k ??= k(5)] ??= k(6); return [$a, $b, $k]; });
t('in a key, its array too', function () { $a = []; $a[$a[k('i')] ??= k('j')] ??= $a[k('l')] ??= k('m'); return $a; });
// Several.
t('nested', function () { $b = []; $b[k('a')][k('b')] ??= k(3); return $b; });
t('nested, set', function () { $b = ['a' => ['b' => 0]]; $b[k('a')][k('b')] ??= k(3); return $b; });
t('literal and ++', function () { $i = 0; $b = []; $b['x'][$i++] ??= 'v'; $b[$i++]['y'][$i++] ??= 'w'; return [$i, $b]; });
t('the array changes in the key', function () { $b = []; $f = function () use (&$b) { $b['k'] = 'there'; return 'k'; }; $b[$f()] ??= 'v'; return $b; });
t('the array changes in the value', function () { $b = []; $b[k('a')] ??= $b = 5; return $b; });
t('the array is replaced', function () { $b = []; $b[k('a')][k('b')] ??= count($b = ['n' => 1]); return $b; });
t('a copy', function () { $b = []; $c = $b; $c[k(0)] ??= $b; return [$b, $c]; });
// Properties.
t('property', function () { $o = new O; $i = 0; $o->p[$i++] ??= 'v'; return [$i, $o]; });
t('its name', function () { $o = new O; $o->{k('q')} ??= k(1); return $o; });
t('its name and a key', function () { $o = new O; $o->{k('q')}[k('a')][k('b')] ??= k(1); return $o; });
t('property of a property', function () { $o = new O; $o->o = new O; $o->{k('o')}->{k('q')} ??= k(1); return $o; });
t('through an element', function () { $b = [new O]; $i = 0; $b[$i++]->q ??= 'v'; $i = 0; $b[$i++]->p[$i++] ??= 'w'; return [$i, $b]; });
t('dynamic', function () { $o = new stdClass; $o->{k('n')} ??= 1; return $o; });
t('the object changes', function () { $o = new O; $a = $o; $o->{k('q')} ??= $o = new O; return [$a->q === null, $o->q === $o]; });
t('magic', function () { $o = new G; $o->{k('m')} ??= k(1); $o->{k('m')} ??= k(2); return 1; });
t('$this', function () { return (function () { $i = 0; $this->p[$i++] ??= 'v'; $this->{k('q')} ??= 2; return [$i, $this]; })->call(new O); });
// Static properties, variable variables, $GLOBALS.
t('static', function () { $i = 0; O::$s[$i++] ??= 'v'; O::$s[k('a')][k('b')] ??= k(1); return [$i, O::$s]; });
t('static, class by a call', function () { O::$t = null; (k('O'))::$t ??= k(2); (k('O'))::$s[k('c')] ??= k(3); return [O::$t, O::$s]; });
t('static, class by name', function () { $c = 'O'; O::$t = null; $c::$t ??= k(1); return O::$t; });
t('variable variable', function () { ${k('v')} ??= k(1); ${k('w')}[k('a')] ??= k(2); return [$v, $w]; });
t('$GLOBALS', function () { $GLOBALS[k('glob')] ??= k(1); $GLOBALS[k('arr')][k('a')] ??= k(2); return [$GLOBALS['glob'], $GLOBALS['arr']]; });
const K = 2;
// A key worked out is a value: a reference it came from may change.
t('assigned through $$n', function () { $n = 'x'; $b = []; $b[$$n = 2] ??= $x = 5; return $b; });
t('assigned to $GLOBALS', function () { $b = []; $b[$GLOBALS['gx'] = 2] ??= $GLOBALS['gx'] = 5; return $b; });
t('an element that is a reference', function () { $z = [1]; $r = &$z[0]; $b = []; $b[$z[0]] ??= $z[0] = 6; return $b; });
t('in parentheses', function () { $i = 0; $b = []; $b[($i)] ??= $i = 5; return $b; });
t('a reference in the value', function () { $x = 2; $b = []; $b[$x] ??= ($r = &$x); return $b; });
t('a constant declared here', function () { $b = []; $b[K] ??= 7; return $b; });
// What names the place is looked up again too, unless it is worked out.
class R1 { static $x; static $l = ['a' => [1]]; public $p = [1]; static function s() { static::$l['b'][k(1)] ??= (static::$l = ['z' => 1]) ? 2 : 0; return static::$l; } function t() { $this->p[k(5)] ??= ($this->p = [9]) ? 3 : 0; return $this->p; } } class R2 { static $x; }
t('$$n', function () { $n = 'a'; $a = $b = []; $$n[0] ??= $n = 'b'; return [$a, $b]; });
t('${worked out}', function () { $n = 'a'; $a1 = $b1 = []; ${$n . 1}[0] ??= $n = 'b'; return [$a1, $b1]; });
t('$GLOBALS[$n]', function () { $GLOBALS['ga'] = $GLOBALS['gb'] = []; $n = 'ga'; $GLOBALS[$n][0] ??= $n = 'gb'; return [$GLOBALS['ga'], $GLOBALS['gb']]; });
t('$c::$x', function () { $c = R1::class; $c::$x ??= $c = R2::class; return [R1::$x, R2::$x]; });
t('$o->$n', function () { $o = new stdClass; $n = 'p'; $o->$n ??= $n = 'q'; return $o; });
t('$o->{worked out}', function () { $o = new stdClass; $n = 'p'; $o->{$n . '1'} ??= $n = 'q'; return $o; });
t('its array is replaced', fn() => [R1::s(), (new R1)->t()]);
// What the path starts at.
t('call', function () { $o = new O; $f = function () use ($o) { echo 'f '; return $o; }; $f()->q ??= k(1); $f()->p[k('a')] ??= k(2); $f()->p[k('a')] ??= k(3); $f()->p[k('b')][k('c')] ??= k(4); return $o; });
t('call, property of a property', function () { $o = new O; $o->o = new O; $f = function () use ($o) { echo 'f '; return $o; }; $f()->o->q ??= k(1); $f()->o->p[k('a')] ??= k(2); return $o; });
t('call giving an ArrayAccess', function () { $a = new AA; $f = function () use ($a) { echo 'f '; return $a; }; $f()[k('a')] ??= k(1); return $a->d; });
// ArrayAccess.
t('ArrayAccess', function () { $a = new AA; $a[k('x')] ??= k(1); echo '| '; $a[k('x')] ??= k(2); return $a->d; });
t('ArrayAccess, null there', function () { $a = new AA; $a->null = true; $a[k('x')] ??= k(1); return $a->d; });
t('ArrayAccess, nested', function () { $a = new AA; $a['in'] = new AA; echo '| '; $a[k('in')][k('y')] ??= k(1); return $a->d['in']->d; });
t('ArrayAccess, missing nested', function () { $a = new AA; $a[k('no')][k('y')] ??= k(1); return $a->d; });
t('ArrayAccess, object key', function () { $a = new AA; $a[$k = new S(3)] ??= 1; return 1; });
t('ArrayAccess in a property', function () { $o = new O; $o->q = new AA; $o->q[k('x')] ??= k(1); return $o->q->d; });
// The value throws, or is used; what the keys hold is released.
t('throws', function () { $b = []; try { $b[k('a')][new S(4) . ''] ??= throw new Exception('no'); } finally { echo 'finally '; echo json_encode($b), ' '; } });
t('key throws', function () { $b = []; try { $b[k('a')][throw new Exception('no')] ??= k(1); } finally { echo json_encode($b), ' '; } });
t('used', function () { $b = []; $r = $b[k('a')] ??= k(1); $s = $b[k('a')] ??= k(2); $c[k('x')] ??= $b[k('y')] ??= k(3); return [$r, $s, $b, $c, 1 + ($b[k('z')] ??= k(4))]; });
t('used, by an argument', function () { $b = []; return array_sum([$b[k('a')] ??= 5, $b[k('a')] ??= 6]); });
t('in a loop', function () { $b = []; foreach (['x', 'y', 'x'] as $w) $b[strrev($w)][] = $n = ($b[strrev($w) . 'n'] ??= k($w)); return $b; });
t('in a generator', function () { $g = (function () { $b = []; $b[yield 'key'] ??= yield 'value'; return $b; })(); echo $g->current(), ' '; echo $g->send('a'), ' '; $g->send('v'); return $g->getReturn(); });
t('released', function () { $b = ['o' => null]; $b[(string) ($s = new S(5))] ??= 1; unset($s); echo '| '; $o = new O; $o->q = 1; $o->{(new S('q')) . ''} ??= 2; return $b; });
// An object in what is worked out goes when the assignment is done with it.
class Key { public $n; function __construct($n) { $this->n = $n; } function __toString(): string { return "$this->n"; } function __destruct() { echo "~$this->n "; } }
class Bag implements ArrayAccess { public $d = []; function offsetExists($o): bool { return isset($this->d["$o"]); } function offsetGet($o): mixed { return $this->d["$o"]; } function offsetSet($o, $v): void { $this->d["$o"] = $v; } function offsetUnset($o): void {} }
t('object key, not set', function () { $a = new Bag; $a[new Key('n')] ??= k('v'); echo '| '; return $a->d; });
t('object key, set', function () { $a = new Bag; $a['n'] = 1; $a[new Key('n')] ??= k('v'); echo '| '; return $a->d; });
t('object keys', function () { $a = new Bag; $a['in'] = new Bag; $a[new Key('in')][new Key('n')] ??= k('v'); echo '| '; $a[new Key('in')][new Key('n')] ??= k('v'); echo '| '; return $a->d['in']->d; });
t('object key, the value throws', function () { $a = new Bag; try { $a[new Key('n')] ??= throw new Exception('no'); } catch (Exception $e) { echo 'caught '; } echo '| '; return $a->d; });
t('object key, finally', function () { $a = new Bag; try { try { $a[new Key('n')] ??= throw new Exception('no'); } finally { echo 'finally '; } } catch (Exception $e) { echo 'caught '; } echo '| '; return $a->d; });
foreach (['send', 'throw', 'none'] as $how) t("object key, a generator, $how", function () use ($how) { $a = new Bag; $g = (function () use ($a) { try { $a[new Key('n')] ??= yield 1; } catch (Exception $e) { echo 'caught '; } echo '| '; yield 2; })(); $g->current(); echo 'waits '; if ($how === 'send') $g->send('v'); if ($how === 'throw') $g->throw(new Exception('no')); $g = null; echo 'gone '; return $a->d; });
t('string offset', function () { $s = 'abc'; $s[k(1)] ??= 'x'; $s[k(5)] ??= 'x'; return $s; });
t('of a scalar', function () { $s = 5; $s[k(1)] ??= 'x'; return $s; });
t('of null', function () { $n = null; $n->{k('p')} ??= k(1); return $n; });
