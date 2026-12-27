<?php
// #745: what the path of ??= starts with, a builtin's result among it, is
// worked out once, before the names after it.
namespace N;
const P = 'q';
function count($x) { echo 'N '; global $z; return $z; }
$z = (object)[]; $n = 0;
count(1)->{'k' . ++$n} ??= 4; echo json_encode($z), $n, "\n";
count(1)->{'k' . $n} ??= $n++; echo json_encode($z), $n, "\n";
count(1)->list[++$n][] = 1; count(1)->list[$n][++$n] ??= 5; echo json_encode($z), $n, "\n";
$a = [(object)['x' => 1, 'y' => 2]]; echo array_pop($a)->{\count($a) ? 'x' : 'y'} ??= 3, "\n";
$a = [(object)['x' => 1], (object)['y' => null]]; echo \array_pop($a)->{\count($a) ? 'y' : 'x'} ??= 3, ' ', json_encode($a), "\n";
$a = [['k' => 1], ['k' => null]]; echo array_pop($a)['k'] ??= \count($a), "\n"; echo array_shift($a)[\count($a) ? 'z' : 'k'] ??= 'none', "\n";
$i = 0; echo array_values([1, 2])[++$i] ??= 9, $i, ' ', array_values([1, 2])[$i += 5] ??= $i += 1, $i, "\n";
function f() { echo 'f '; return ['a' => null]; }
echo call_user_func('N\f')['a' . ''] ??= 7, ' ', call_user_func_array('N\f', [])['b'] ??= 8, "\n";
$o = ['o' => $p = new \stdClass]; $n = 0;
current($o)->{'p' . ++$n}['x' . ++$n] ??= ++$n; echo json_encode($p), $n, "\n";
get_object_vars($p)['none'] ??= print("value\n");
try { current([1])['x'] ??= 1; } catch (\Error $e) { echo get_class($e), ': ', $e->getMessage(), "\n"; }
try { \ord('a')->x ??= 1; } catch (\Error $e) { echo get_class($e), ': ', $e->getMessage(), "\n"; }
try { \strlen(...['x'])->a ??= 1; } catch (\Error $e) { echo get_class($e), ': ', $e->getMessage(), "\n"; }
try { array_pop($none)['x'] ??= 1; } catch (\Error $e) { echo get_class($e), ': ', $e->getMessage(), "\n"; }

// Keys as they are, through ArrayAccess.
class A implements \ArrayAccess { function offsetExists($o): bool { echo 'e', json_encode($o), gettype($o), ' '; return false; } function offsetGet($o): mixed { return null; } function offsetSet($o, $v): void { echo 's', json_encode($o), gettype($o), ' '; } function offsetUnset($o): void {} }
$a = new A; $a[1.5] ??= 1; $a[null] ??= 1; $a['5'] ??= 1; $a[true] ??= 1; $a[+'1.5'] ??= 1; $a[!$a] ??= 1; echo "\n";
function g() { $b = []; $i = 0; $b['l' . 'm'][$i++][yield 1] ??= yield 2; return $b; }
$g = g(); $g->current(); $g->send('k'); $g->send('v'); echo json_encode($g->getReturn()), "\n";
$b = []; $b[match (true) { default => (function () { $q = []; return $q['z'] ??= 'w'; })() }] ??= 3; echo json_encode($b), "\n";

// Variable class name on static property: read resolves $c before the key, write resolves $c again.
class SA { public static $a = [SB::class => 1]; public static $u = []; }
class SB { public static $a = []; public static $u = []; }
$c = SA::class; echo ($c::$a[$c = SB::class] ??= 7), '|', json_encode(SB::$a), "\n";
$c = SA::class; echo ($c::$u[$c = SB::class] ??= 7), '|', json_encode(SA::$u), '|', json_encode(SB::$u), "\n";
// Non-specialized defined()/sprintf() forms still compile in write context.
$x = 'MISSING'; @(\defined($x)[0] ??= 1); @(\defined('A::B')[0] ??= 1); @(\defined(true)[0] ??= 1); @(\defined(null)[0] ??= 1); @(\defined(-1)[0] ??= 1); @(\defined(__LINE__)[0] ??= 1); @(\defined(1 + 2)[0] ??= 1); echo (\sprintf('%x', 1)[0] ??= 'z'), "\n";
// Dynamic class resolution happens before key evaluation, while literal class names and missing static props resolve after keys.
$c = null; $i = 0; try { $c::$a[$i++] ??= 7; } catch (\Error $e) { echo $e->getMessage(), '|'; } echo $i, "\n";
$i = 0; try { Missing745::$a[$i++] ??= 7; } catch (\Error $e) { echo $e->getMessage(), '|'; } echo $i, "\n";
$c = SA::class; $i = 0; try { $c::$missing[$i++] ??= 7; } catch (\Error $e) { echo $e->getMessage(), '|'; } echo $i, "\n";
\spl_autoload_register(function ($cl) { echo "auto($cl) "; if ($cl === 'N\\Auto745') { eval('namespace N; class Auto745 { public static $a = []; }'); } });
$c = 'N\\Auto745'; echo ($c::$a[print('key ')] ??= 7), "\n";
class SM { public static $a = ['k' => 1]; }
$c = SM::class; echo ($c::$a[(SM::$a = []) ? 'k' : 'k'] ??= 7), '|', json_encode(SM::$a), "\n";
