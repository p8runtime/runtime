<?php
// What a static property was declared with is not what it holds: a class that uses a trait starts from the trait's
// declared values, and get_class_vars() and reflection's defaults are the declared ones.
const N = 3;
trait T {
    public static $a = 1;
    public static $list = [1, 2];
    public static $code = N + 1;
    public static ?int $typed = null;
    public static $none;
    private static $hidden = 'h';
    static function set($v) { self::$a = $v; self::$list[] = $v; self::$code = $v; self::$typed = 9; self::$none = $v; self::$hidden = $v; }
    static function all() { return json_encode([self::$a, self::$list, self::$code, self::$typed, self::$none, self::$hidden]); }
}
if (true) { class First { use T; } }
First::set(5);
@T::set(7);
$r = &First::$a;
if (true) { class Second { use T; } }
echo First::all(), ' ', @T::all(), ' ', Second::all(), "\n";
Second::set(6);
$r = 8;
echo First::all(), ' ', @T::all(), ' ', Second::all(), "\n";
// A reference to the trait's own property is not the using class's.
@$t = &T::$none;
$t = 'by reference';
if (true) { class Third { use T; } class Kid extends Third { public static $own = 'own'; } }
echo Third::all(), ' ', Kid::all(), "\n";
Kid::set(4);
Kid::$own = 'changed';
echo Third::all(), ' ', Kid::all(), "\n";

echo json_encode(get_class_vars('First')), "\n", json_encode(get_class_vars('Kid')), "\n";
$c = new ReflectionClass('Kid');
echo json_encode($c->getDefaultProperties()), "\n", json_encode($c->getStaticProperties()), "\n";
foreach (['a', 'list', 'code', 'typed', 'none', 'own'] as $n) {
    $p = $c->getProperty($n);
    echo $n, ' ', json_encode($p->getDefaultValue()), ' ', json_encode($p->hasDefaultValue()), ' ', json_encode($p->getValue()), "\n";
}
class U { public static int $unset; public static $x = 1; }
U::$x = 2;
echo json_encode(get_class_vars('U')), ' ', json_encode((new ReflectionClass('U'))->getDefaultProperties()), ' ';
var_dump((new ReflectionProperty('U', 'unset'))->hasDefaultValue());
