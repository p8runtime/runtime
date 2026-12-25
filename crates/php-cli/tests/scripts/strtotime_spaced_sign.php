<?php
// A relative number's sign may stand apart from its digits, and there may
// be several (timelib's relnumber: `[+-]*[ \t]*[0-9]{1,13}`): #632.
date_default_timezone_set('UTC');
$base = 1000000000;
foreach ([
    'now -5 seconds', 'now - 5 seconds', '- 5 seconds', 'now + 1 day', '2024-01-01 - 1 day', 'now  -  2 hours',
    "now -\t5 seconds", '+ 1week', '-  3days', 'now - 5 seconds + 1 hour', '- 1 month - 2 days', '- 2 days ago',
    '--5 seconds', '+-5 seconds', '-+-5 seconds', '-- 5 seconds', 'now -- 5 minutes', '---1 day',
    'now - - 5 seconds', '+ - 5 seconds', '- 5', 'now -', '-', '- seconds', '+ five days', "-\n5 seconds",
    '10:00 - 5 hours', '10:00 + 1 day', '2024-01-01 10:00:00 - 30 minutes', '2024-01-01T10:00:00+02:00 - 1 hour',
    '@86400 - 1 day', 'tomorrow - 1 second', 'first day of next month - 1 hour','1 January 2024 - 1 day', '2024-01-01 -1 day',
    '- 12 fortnights', '+ 500 msec', '- 1 year', '2024-01-01 10:00 - 0500', '2024-01-01 10:00:00 -05:00 - 1 day', '2024-01-01 10:00 -1 hour',
    '- 1234567890123 seconds', '+ 1 day - 1 week + 3 hours', '-1 day', '+1 week 2 days', '- 0 days', 'now-5 seconds', 'now- 5 seconds',
] as $s) {
    echo json_encode($s), ' => ', var_export(strtotime($s, $base), true), "\n";
}
echo (new DateTime('2024-03-10 12:00:00'))->modify('- 90 minutes')->format('c'), "\n";
echo (new DateTimeImmutable('2024-03-10 12:00:00 - 1 day'))->format('c'), "\n";
echo date_create('2024-03-10')->modify('+ 1 month - 1 day')->format('c'), "\n";
// A DateInterval's text is read by the same rules.
foreach ([
    '-3 days', '- 3 days', '- 3 days + 4 hours', '+-2 weeks', '-- 1 month', "-\t5 min", '- 1234 sec', '1 year - 2 months', '- 1 year', '- - 1 day',
    '2 days ago', '1 month 2 days ago', '1 day ago 2 hours', '-1 day ago', 'next month', 'last week', 'yesterday', 'tomorrow', 'today', 'now',
    'first day of next month', 'monday', '+1 weekday', '3 weekdays', '1 fortnight', '500 msec', '1day2hours', '1 day, 2 hours', '-1 week 2 days', '0 days',
] as $s) {
    try {
        $i = DateInterval::createFromDateString($s);
        echo json_encode($s), ' => ', json_encode([$i->y, $i->m, $i->d, $i->h, $i->i, $i->s, $i->f, $i->invert, $i->days]), "\n";
    } catch (DateMalformedIntervalStringException $e) {
        echo json_encode($s), ' => ', get_class($e), "\n";
    }
}
echo date_create('2024-03-10')->add(DateInterval::createFromDateString('2 days ago'))->format('c'), "\n";
foreach (['+1 weekday', '3 weekdays'] as $s) {
    echo $s, ' => ', date('D Y-m-d', strtotime($s, 1710072000 + 86400)), "\n"; // from a Monday
}
