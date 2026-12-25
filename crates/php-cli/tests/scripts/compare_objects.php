<?php
// An object beside a value of another type, in every comparison: cast to that type (its __toString(), PHP's
// notice for a number), an array uncomparable; and values that contain themselves.
class P { public $v = 1; }
class S { public $s; function __construct($s = '5') { $this->s = $s; } function __toString(): string { echo "($this->s)"; return $this->s; } }
class T { function __toString(): string { throw new Exception('no string'); } }
class R { public int $a; public $b = 2; }
enum E { case A; case B; }
set_error_handler(function ($no, $text) { echo "[$no $text] "; return true; });
$values = ['int 1' => 1, 'int 5' => 5, 'float 1.5' => 1.5, 'NAN' => NAN, "'abc'" => 'abc', "'5'" => '5', "''" => '', 'null' => null, 'true' => true, 'false' => false, 'list' => [1, 2], 'empty' => []];
$objects = ['P' => new P, 'S' => new S, 'S abc' => new S('abc'), 'enum' => E::A, 'closure' => strlen(...)];
function answers($x, $y) {
    $r = [];
    foreach (['==' => fn() => $x == $y, '!=' => fn() => $x != $y, '===' => fn() => $x === $y, '<' => fn() => $x < $y, '<=' => fn() => $x <= $y, '>' => fn() => $x > $y, '>=' => fn() => $x >= $y, '<=>' => fn() => $x <=> $y] as $op => $f) {
        try { $r[] = json_encode($f()); } catch (Throwable $e) { $r[] = get_class($e) . ': ' . $e->getMessage(); }
    }
    return implode(' ', $r);
}
foreach ($objects as $o => $object) foreach ($values as $v => $value) {
    echo "$o, $v: ", answers($object, $value), "\n";
    echo "$v, $o: ", answers($value, $object), "\n";
}
echo 'throws: ', answers(new T, 'a'), "\n", 'throws, number: ', answers(1, new T), "\n";
echo "-- objects\n";
$unset = new P; unset($unset->v);
$pairs = ['same class' => [new P, new P], 'other class' => [new P, new S], 'enums' => [E::A, E::B], 'enum itself' => [E::A, E::A],
    'uninitialised' => [new R, new R], 'one initialised' => [new R, (function () { $r = new R; $r->a = 1; return $r; })()],
    'initialised, not' => [(function () { $r = new R; $r->a = 1; return $r; })(), new R], 'unset' => [$unset, new P], 'dynamic' => [(object) ['a' => 1], (object) ['a' => 2]], 'dynamic, more' => [(object) ['a' => 1, 'b' => 1], (object) ['a' => 2]], 'dynamic, other' => [(object) ['a' => 1], (object) ['b' => 1]]];
foreach ($pairs as $name => [$x, $y]) echo "$name: ", answers($x, $y), "\n";
echo "-- inside arrays and objects\n";
$holds = new P; $holds->v = new S; $text = new P; $text->v = '5';
echo answers([new S], ['5']), "\n", answers(['5'], [new S]), "\n", answers(['k' => [new P]], ['k' => [1]]), "\n", answers($holds, $text), "\n", answers($text, $holds), "\n";
$a = ['x' => new S, 'y' => new P]; $b = ['x' => '5', 'y' => 1]; echo answers($a, $b), "\n";
echo "-- where values are compared\n";
if (new P == 1) echo "if\n";
if (!(new P < 1)) echo "not less\n";
while (new P != 1) { echo "never\n"; break; }
switch ('5') { case new P: echo "P\n"; break; case new S: echo "S\n"; break; default: echo "none\n"; }
switch (new S('abc')) { case 'x': echo "x\n"; break; case 'abc': echo "abc\n"; break; }
echo json_encode([in_array('5', [new P, new S]), in_array(new S, ['4', '5']), in_array(1, [new P]), array_search('5', [new S('4'), new S]), array_keys([new S, 'x', '5'], '5')]), "\n";
echo json_encode([max(new P, 5) instanceof P, max(5, new P) instanceof P, min(new P, 5) instanceof P, max([new P, 0]) instanceof P, max('a', new S) instanceof S, min([1, 2], new P) === [1, 2]]), "\n";
$list = [new S('c'), 'b', new S('a')]; sort($list); echo implode(',', $list), "\n";
$list = [3, new P, 2]; sort($list); echo implode(',', array_map(get_debug_type(...), $list)), "\n";
$list = [new S('a'), 'a', 'b']; echo count(array_unique($list, SORT_REGULAR)), "\n";
$heap = new SplMinHeap; foreach ([5, new P, 0] as $v) $heap->insert($v); echo get_debug_type($heap->extract()), "\n";
$t = [new T, 'a']; try { sort($t); } catch (Throwable $e) { echo get_class($e), ': ', $e->getMessage(), "\n"; }
try { in_array('a', [new T, 'a']); } catch (Throwable $e) { echo get_class($e), ': ', $e->getMessage(), "\n"; }
class G { function __toString(): string { global $held, $again; $held = 'changed'; $again = in_array('g', [new H]); return 'g'; } }
class H { function __toString(): string { return 'g'; } }
$held = ['g', new G, 'z']; echo json_encode([in_array('x', $held), $held, $again]), "\n";
$held = [new G, 'a']; sort($held); echo json_encode($held), "\n";
$held = ['a' => new G]; echo json_encode($held == ['a' => 'g']), ' ', json_encode($held), "\n";
$t = 'x'; function local() { $a = [new H, 1]; $b = 2; $r = in_array('g', $a) && $b === 2; return [$r, count($a), $b]; } echo json_encode(local()), "\n";
foreach ([1, 2] as $i) { try { echo $i, json_encode(new T == 'a'); } catch (Exception $e) { echo 'caught ', $e->getLine(), "\n"; } }
