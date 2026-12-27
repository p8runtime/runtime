<?php
// The zones of a country, and what timezone_identifiers_list() takes.
foreach (["CA", "NZ", "US", "AQ", "GB", "ZZ", "ca", "12"] as $c) echo $c, " ", json_encode(DateTimeZone::listIdentifiers(DateTimeZone::PER_COUNTRY, $c)), "\n";
var_dump(timezone_identifiers_list(4096, "CA") === DateTimeZone::listIdentifiers(4096, "CA"));
foreach (["", "C", "CAN", null] as $c) foreach (["timezone_identifiers_list", "DateTimeZone::listIdentifiers"] as $f) try { var_dump($f(4096, $c)); } catch (Throwable $e) { echo get_class($e), ": ", $e->getMessage(), "\n"; }
try { timezone_identifiers_list(DateTimeZone::PER_COUNTRY); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
// Every zone but UTC is in one country, and the lists together are the whole list.
$all = []; foreach (range("A", "Z") as $a) foreach (range("A", "Z") as $b) if ($l = timezone_identifiers_list(4096, $a . $b)) { echo $a, $b, count($l), " "; array_push($all, ...$l); }
sort($all); var_dump(count($all), array_values(array_diff(timezone_identifiers_list(), $all)));
// The country means nothing with another group.
var_dump(count(timezone_identifiers_list(1, "CA")), count(timezone_identifiers_list(4097, "CA")), count(timezone_identifiers_list(DateTimeZone::ALL, "C")), timezone_identifiers_list(DateTimeZone::UTC), timezone_identifiers_list(0));
