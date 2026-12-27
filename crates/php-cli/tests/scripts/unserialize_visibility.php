<?php
// #680: a property saved with another visibility than the class has now is
// that property (is_property_visibility_changed), in every direction.
// (Without the deprecation of a new dynamic property: #596.)
error_reporting(E_ALL & ~E_DEPRECATED);
set_error_handler(function ($n, $m) { if ($n != E_DEPRECATED) echo "  [$n] $m\n"; return true; });

class Pub { public $x = 0; }
class Pro { protected $x = 0; }
class Pri { private $x = 0; }
class FromPub extends Pub {}
class FromPro extends Pro {}
class FromPri extends Pri {}
class OverPri extends Pri { public $x = 'own'; }
class OverPriPro extends Pri { protected $x = 'own'; }
class OverPriPri extends Pri { private $x = 'own'; }
class Wider extends Pro { public $x = 'own'; }
class Third extends OverPri {}
class None {}
#[AllowDynamicProperties] class Any {}
class IntPub { public int $x = 0; }
class IntPri { private int $x = 0; }
class IntFromPri extends IntPri {}
class FloatPro { protected float $x = 0.5; }
class Once { public function __construct(public readonly int $x) {} }
class Shared { public static $x = 'static'; }
class SharedPro { protected static $x = 1; }
class SharedPri { private static $x = 1; }
class FromShared extends SharedPri {}
class Two { public $x = 0; protected $y = 0; private $z = 0; }
class Woken { public $x = 0; function __wakeup() { echo '  woken with ', json_encode($this->x), "\n"; } }
class Taken { public $x = 0; function __unserialize(array $a): void { echo '  given ', shown($a), "\n"; } }

function shown($v) { return str_replace("\0", '~', json_encode(array_map(fn($k, $v) => [strtr((string)$k, "\0", '~'), $v], array_keys((array)$v), (array)$v))); }
function read(string $class, array $saved) {
    $s = 'O:' . strlen($class) . ":\"$class\":" . count($saved) . ':{';
    foreach ($saved as [$k, $v]) $s .= 's:' . strlen($k) . ":\"$k\";" . $v;
    echo $class, ' ', strtr(json_encode($saved), ['\u0000' => '~']), "\n";
    try {
        $o = unserialize($s . '}');
        echo '  ', shown($o), ' json ', json_encode($o), "\n";
        if ($o) echo '  ', str_replace("\0", '~', serialize($o)), "\n";
    } catch (Throwable $e) { echo '  ', get_class($e), ': ', $e->getMessage(), "\n"; }
}

foreach (['Pub', 'Pro', 'Pri', 'FromPub', 'FromPro', 'FromPri', 'OverPri', 'OverPriPro', 'OverPriPri', 'Wider', 'Third', 'None', 'Any', 'Shared', 'SharedPro', 'SharedPri', 'FromShared', 'Woken', 'Taken'] as $c) {
    foreach (['x', "\0*\0x", "\0$c\0x", "\0" . strtolower($c) . "\0x"] as $k) read($c, [[$k, 'i:7;']]);
    if ($p = get_parent_class($c)) {
        read($c, [["\0$p\0x", 'i:7;']]);
        read($c, [["\0" . strtolower($p) . "\0x", 'i:7;']]);
    }
    read($c, [["\0Pri\0x", 'i:7;']]);
    read($c, [["\0Gone\0x", 'i:7;']]);
}
echo "-- typed\n";
foreach (['IntPub', 'IntPri', 'IntFromPri', 'FloatPro', 'Once'] as $c)
    foreach (['x', "\0*\0x", "\0$c\0x", "\0IntPri\0x"] as $k) {
        read($c, [[$k, 'i:7;']]);
        read($c, [[$k, 's:1:"7";']]);
    }
echo "-- the same one twice, and several\n";
read('Pub', [['x', 'i:1;'], ["\0*\0x", 'i:2;'], ["\0Pub\0x", 'i:3;']]);
read('Pub', [["\0Pub\0x", 'i:3;'], ['x', 'i:1;']]);
read('OverPri', [["\0Pri\0x", 'i:1;'], ["\0*\0x", 'i:2;']]);
read('Two', [["\0Two\0x", 'i:1;'], ['y', 'i:2;'], ["\0*\0z", 'i:3;']]);
read('Two', [["\0*\0x", 'a:0:{}'], ["\0Two\0y", 'R:2;']]);
read('Two', [["\0*\0X", 'i:1;'], ["\0*\0w", 'i:2;'], ["\0Two\0w", 'i:3;']]);
echo "-- it is the property\n";
$o = unserialize("O:3:\"Pub\":1:{s:4:\"\0*\0x\";i:7;}");
$o->x++;
var_dump($o->x); echo shown($o), "\n";
echo "-- names no property can have, and virtual properties\n";
class OnlyStatic { public static $s = 1; }
class Virt { public $x = 0; public $v { get => 5; } public $b { get => $this->b; set => $value; } }
class VirtSub extends Virt {}
class VirtPro { protected $v { get => 5; } }
foreach (['Pub', 'OnlyStatic', 'Virt'] as $c)
    foreach (["\0", "\0x", "\0\0x", "\0xy", "\0*\0", "\0flags", "\0A\0b\0x", ''] as $k) read($c, [[$k, 'i:7;']]);
foreach (['Virt', 'VirtSub', 'VirtPro'] as $c) foreach (['v', "\0*\0v", "\0$c\0v", "\0No\0v", 'b', "\0*\0b"] as $k) {
    echo $c, ' ', strtr($k, "\0", '~'), "\n";
    echo '  ', shown(unserialize('O:' . strlen($c) . ":\"$c\":1:{s:" . strlen($k) . ":\"$k\";i:7;}")), "\n";
}
// ArrayObject's members have a rule of their own (object_properties_load).
class AoPub extends ArrayObject { public $x = 0; }
class AoPro extends ArrayObject { protected $x = 0; }
class AoPri extends ArrayObject { private $x = 0; }
class AoFromPri extends AoPri {}
class AoOverPri extends AoPri { public $x = 'own'; }
class AoWider extends AoPro { public $x = 'own'; }
class AoIntPub extends ArrayObject { public int $x = 0; }
class AoIntPro extends ArrayObject { protected int $x = 0; }
function members($v) { $p = $v->__serialize()[2]; return str_replace(['\u0000'], '~', json_encode($p)); }
foreach (['AoPub', 'AoPro', 'AoPri', 'AoFromPri', 'AoOverPri', 'AoWider', 'AoIntPub', 'AoIntPro'] as $c)
    foreach (array_unique(['x', "\0*\0x", "\0$c\0x", "\0" . strtolower($c) . "\0x", "\0" . get_parent_class($c) . "\0x", "\0AoPri\0x", "\0Gone\0x"]) as $k)
        foreach (['i:7;', 's:1:"7";'] as $v) {
            if ($v[0] == 's' && $c[2] != 'I') continue;
            echo $c, ' ', strtr($k, "\0", '~'), ' ', $v, ' ';
            try { echo members(unserialize('O:' . strlen($c) . ":\"$c\":4:{i:0;i:0;i:1;a:0:{}i:2;a:1:{s:" . strlen($k) . ":\"$k\";{$v}}i:3;N;}")), "\n"; }
            catch (Throwable $e) { echo get_class($e), ': ', $e->getMessage(), "\n"; }
        }
class AoVirt extends ArrayObject { public int $v { get => 42; } }
try { (new AoVirt)->__unserialize([0, [], ['v' => 99], null]); echo "AoVirt ok\n"; }
catch (Throwable $e) { echo 'AoVirt ', get_class($e), ': ', $e->getMessage(), "\n"; }
class HasProp { public $y = 1; }
var_dump(@unserialize("O:7:\"HasProp\":1:{s:5:\"\0\0a\0x\";i:1;}"));
