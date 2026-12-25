<?php
// The autoloader of a class's trait declares the class itself: the name is taken already, by the declaration being linked.
spl_autoload_register(function ($n) {
    echo "[$n] ";
    if ($n === 'T') {
        eval('class C {}');
    } else {
        eval("class $n {}");
    }
});
if (true) {
    class C extends P implements I { use T; }
}
