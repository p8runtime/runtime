<?php
// Unions with intersections in them, `(A&B)|C`: what they accept, how
// messages show them and what reflection says of them (#611).
interface A {} interface B {} interface E {} class C {} class D {}
class AB implements A, B {} class BE implements B, E {} class CAB extends C implements A, B {}
class T {
    public (A&B)|null $p = null;
    public (A&B)|(B&E)|C|int $q = 0;
    function m((A&B)|C|null $x, $y = null): (A&B)|static { return $y ?? $this; }
}
class U extends T {}
function f(C|(A&B) $v) {} function g((A&B)|(B&E) $v) {} function h((A&B)|int $v) {} function k(A&B $v) {} function l((A&B)|iterable|null $v) {} function m(A|B $v) {}
function r($v): (A&B)|C { return $v; }
function gen($v): (A&B)|Traversable { yield $v; }
function d((A&B)|null $x = null, (\A&\B)|false $y = false) { echo "d ok\n"; }
function va((A&B)|C ...$v) {}
foreach (['f', 'g', 'h', 'k', 'l', 'm', 'r', 'd', 'va', 'gen'] as $fn) {
    $rf = new ReflectionFunction($fn);
    foreach ([...array_map(fn($p) => $p->getType(), $rf->getParameters()), $rf->getReturnType()] as $t) {
        if (!$t) continue;
        echo $fn, ' ', get_class($t), ' ', $t, ' ', var_export($t->allowsNull(), true), "\n";
        if ($t instanceof ReflectionUnionType) foreach ($t->getTypes() as $u) {
            echo '  ', get_class($u), ' ', $u, ' ', var_export($u->allowsNull(), true), ' ', $u instanceof ReflectionIntersectionType ? implode(',', array_map(fn($n) => $n->getName(), $u->getTypes())) : $u->getName(), "\n";
        }
    }
    foreach ([new AB, new BE, new C, new D, new CAB, "5", null, [1]] as $v) {
        try { $fn($v); echo "$fn ok ", get_debug_type($v), "\n"; } catch (TypeError $e) { echo preg_replace('/, called.*/', '', $e->getMessage()), "\n"; }
    }
}
$t = new T;
foreach (['p', 'q'] as $prop) {
    echo new ReflectionProperty('T', $prop)->getType(), "\n";
    foreach ([new AB, new BE, new C, new D, "5", null] as $v) {
        try { $t->$prop = $v; echo "$prop ok ", get_debug_type($t->$prop), "\n"; } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
    }
}
foreach ([new T, new U] as $o) foreach ([[null, null], [new C, new AB], [null, new C], [new D, null], [null, new T]] as $args) {
    try { $o->m(...$args); echo "m ok\n"; } catch (TypeError $e) { echo preg_replace('/, called.*/', '', $e->getMessage()), "\n"; }
}
echo preg_replace('/@@ .*/', '@@', new ReflectionMethod('T', 'm'));
