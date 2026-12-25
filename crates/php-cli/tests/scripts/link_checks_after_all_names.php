<?php
// What a class may not extend is found out when everything it names is there.
spl_autoload_register(function ($n) {
    echo "[$n] ";
    eval(($n[0] === 'I' ? 'interface' : 'trait') . " $n {}");
});
if (true) {
    class C extends P implements I { use T; }
}
