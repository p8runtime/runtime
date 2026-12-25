<?php

use App\Http\Controllers\PostController;
use Illuminate\Support\Facades\Route;

// The three pages of bench/pages: a route that only answers, a page from the database, and JSON from the database.
Route::get('/plain', fn () => response('hello')->header('Content-Type', 'text/plain; charset=UTF-8'));
Route::get('/posts', [PostController::class, 'index']);
Route::get('/api/posts', [PostController::class, 'json']);
