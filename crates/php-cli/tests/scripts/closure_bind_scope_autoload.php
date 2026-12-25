<?php
// A closure bound to a class by name: a class nothing declared yet is
// autoloaded (zend_lookup_class), as Laravel's cached closure routes need.
spl_autoload_register(function ($class) {
    echo "[load $class]";
    if ($class === 'Bad') { throw new LogicException('from the autoloader'); }
    if ($class !== 'Nope') { eval("class $class { private static \$p = 'private of $class'; }"); }
});
$read = function () { return self::$p; };
echo $read->bindTo(null, 'A1')(), "\n";
echo Closure::bind($read, null, 'B1')(), "\n";
echo Closure::bind(fn() => self::$p, null, '\C1')(), "\n";
echo $read->bindTo(null, 'a1')(), "\n";
set_error_handler(function ($level, $message) { echo "$level: $message\n"; return true; });
var_dump($read->bindTo(null, 'Nope'));
var_dump($read->bindTo(null, 'not a class'));
try {
    $read->bindTo(null, 'Bad');
} catch (LogicException $e) {
    echo $e->getMessage(), "\n";
}
class Holder { public function bound($closure) { return $closure->bindTo($this, 'D1'); } }
var_dump((new Holder)->bound(function () { return [self::$p, get_class($this)]; })());
