<?php
class C { public $o; static function f(...$a) { return 'f' . implode(',', $a); } function g(...$a) { return 'g' . implode(',', $a); } static function k($n) { return [self::{$n}(1), self::{$n}(...)(2), static::{'f'}(...)(3), self::$n(...)(4), self::{$n}(...[5, 6])]; } }
class D extends C { static function p() { return [parent::{'f'}(1), parent::{'f'}(...)(2)]; } }
$m = 'f'; $g = 'g'; $c = 'C'; $o = new C; $o->o = $o; $z = null;
function t($f) { try { echo json_encode($f()), "\n"; } catch (Throwable $e) { echo get_class($e), ': ', $e->getMessage(), "\n"; } }
t(fn() => C::$m(...)(1)); t(fn() => $c::$m(...)(1)); t(fn() => $o::$m(...)(1)); t(fn() => C::{$m}(...)(1)); t(fn() => C::{'f'}(...)(1)); t(fn() => $c::{'f'}(...)(1)); t(fn() => (new C)::{'f'}(...)(1)); t(fn() => C::{'f'}(?, 2)(1)); t(fn() => C::{'f'}(...[1, 2])); t(fn() => $c::{'f'}(...[1, 2]));
t(fn() => $o?->$g(1)); t(fn() => $o?->{$g}(1)); t(fn() => $o?->{'g'}(1, 2)); t(fn() => $o?->{'g'}(...[1, 2])); t(fn() => $z?->{'g'}(1)); t(fn() => $z?->$g(print('no'))); t(fn() => $o?->o->{'g'}(3)); t(fn() => $z?->o->{'g'}(3)); t(fn() => $o?->{'none'}());
t(fn() => $o->{'g'}(...)(1)); t(fn() => $o->$g(...)(1)); t(fn() => $o->{$g}(?, 2)(1)); t(fn() => C::k('f')); t(fn() => D::p()); t(fn() => C::{'none'}(...));
