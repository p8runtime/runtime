<?php
// getName() and getAttributes() of every kind of function a reflection
// object holds, and of one that holds none (they fail as every other
// method does), beside a method that reads the function's description.
#[Attribute] class A { function __construct(public $v = 0) {} }
class C { #[A(1)] function m(int $a = 5) {} static function s() {} function __call($n, $a) {} }
#[A(3)] function f() {}
class RM extends ReflectionMethod { function __construct() {} }
class RF extends ReflectionFunction { function __construct() {} }
$all = [
    'method' => new ReflectionMethod('C', 'm'),
    'static' => new ReflectionMethod('C', 's'),
    'user function' => new ReflectionFunction('f'),
    'builtin' => new ReflectionFunction('strlen'),
    'closure' => new ReflectionFunction(#[A(2)] fn(int $x) => 1),
    'builtin closure' => new ReflectionFunction(strlen(...)),
    'method closure' => new ReflectionFunction((new C)->m(...)),
    'magic closure' => new ReflectionFunction((new C)->nothere(...)),
    'builtin method' => new ReflectionMethod('ArrayObject', 'count'),
    'builtin interface' => new ReflectionMethod('Countable', 'count'),
    'invoke' => new ReflectionMethod(function () {}, '__invoke'),
    'unmade method' => new RM,
    'unmade function' => new RF,
    'without constructor' => (new ReflectionClass('ReflectionMethod'))->newInstanceWithoutConstructor(),
];
foreach ($all as $what => $r) {
    foreach (['getName', 'getAttributes', 'getNumberOfParameters'] as $m) {
        if ($m === 'getName' && $what === 'method closure' || $m !== 'getAttributes' && $what === 'magic closure') {
            continue; // (#691)
        }
        try {
            $v = $r->$m();
            $v = is_array($v) ? array_map(fn($a) => [$a->getName(), $a->getArguments()], $v) : $v;
            echo "$what $m: ", preg_replace('~:[^"]*:\d+~', '', json_encode($v)), "\n";
        } catch (Throwable $t) {
            echo "$what $m: ", get_class($t), ': ', $t->getMessage(), "\n";
        }
    }
}
$r = $all['method'];
foreach ([[null, 5], ['Nope', 2], ['A'], ['B'], ['A', 2]] as $args) {
    try {
        echo count($r->getAttributes(...$args)), "\n";
    } catch (Throwable $t) {
        echo get_class($t), ': ', $t->getMessage(), "\n";
    }
}
