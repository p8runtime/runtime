<?php
// The other names in braces, and names through a variable.
const P = 'q', M = 'n';
class C { public $q = 'the q', $P = 'the P', $x = 'the x', $list = ['k' => 1]; public static $q2 = 'static q'; function m() { return 'the m'; } function n() { return 'the n'; } function M2() { return 'M2'; } static function s() { return 's'; } function __get($n) { return "__get $n"; } function __call($n, $a) { return "__call $n"; } }
$o = new C; $a = 'x'; $x = 'q'; $m = 'M2';
echo $o->{P}, ' ', $o->P, ' ', $o?->{P}, ' ', $o->{'P'}, ' ', $o->{\P}, "\n";
echo $o->{M}(), ' ', $o?->{M}(), ' ', $o->M(), ' ', $o->{$m}(), "\n";
echo "{$o->{P}} {$o->{'x'}} {$o->{$a}}\n";
echo $o->$a, ' ', $o->$$a, ' ', $o->${'a'}, ' ', $o->${'x'}, "\n";
$o->{P} = 5; echo $o->q, $o->P, "\n"; $o->{P}++; $o->{P} .= 'z'; $o->{P} ??= 1; echo $o->q, "\n";
$o->q = []; $o->{P}['k'] = 1; ($o->q = ['k' => 1]); $o->{P}['j'] = 2; echo json_encode($o), "\n";
var_dump(isset($o->{P}), isset($o->{P}['j']), empty($o->{P})); $r = &$o->{P}; $r = 7; echo $o->q, "\n"; unset($o->{P}); echo json_encode($o), "\n";
$o->${'a'} = 'by ${}'; $o->$$a = 'by $$'; echo json_encode($o), "\n";
[$o->{P}, $o->{M}] = [1, 2]; foreach ([3] as $o->{P}) {} echo json_encode($o), "\n";
enum E: string { case A = 'a'; const N = 'name'; const V = self::A->{self::N}; const W = self::A->{'value'}; } echo E::V, E::W, "\n";
const NAME = 'name'; const X1 = E::A->{NAME}; echo X1, "\n";
class S { public static $t = 1, $u = ['k' => 1]; } $t = 't';
S::${'t'} = 2; S::${'t'}++; S::${'t'} += 5; echo S::$t; S::$$t = 9; echo S::$t; S::${'u'}['j'] = 2;
echo json_encode(S::$u), "\n"; S::${'t'} ??= 3; [S::${'t'}, S::$$t] = [1, 2]; foreach ([4, 5] as S::${'t'}) {} $r = &S::${'t'}; $r++; echo S::$t; S::${'t'} = &$r2; $r2 = 'ref'; echo S::$t, isset(S::${'t'}) ? 'set' : 'unset', "\n";
class V { public static $n = 'x', $x = 'static x'; public $o; static function x() { return 'x()'; } static function q() { return 'q()'; } } $n = 'x'; $nn = 'n'; $vo = new V; $vo->o = $vo;
echo V::{$n}(), V::$$nn, V::$$$nn(), ' ', V::${'x'}, ' ', V::${'n'}(), ' ', $vo?->o->{'o'}::{'x'}(), "\n";
echo $o->{true} ?? 'none', $o?->{P . ''} ?? 'none', "\n";
eval('try { C::{"M"}; } catch (Error $e) { echo $e->getMessage(), "\n"; }');
foreach (['$o->{};', '$o->{"a";', 'C::{};', 'C::{"a";', 'C::{"a"} = 1;', '$o->${"a";'] as $code) try { eval($code); echo "ran\n"; } catch (ParseError) { echo "refused\n"; }
