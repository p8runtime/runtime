<?php

namespace Database\Seeders;

use App\Models\Comment;
use App\Models\Post;
use App\Models\User;
use Illuminate\Database\Seeder;
use Illuminate\Support\Carbon;

// The same rows every time: 5 authors, 60 posts, 0 to 4 comments each.
class DatabaseSeeder extends Seeder
{
    public function run(): void
    {
        Carbon::setTestNow('2026-12-01 12:00:00');
        for ($i = 1; $i <= 5; $i++) {
            User::create(['name' => "Author $i", 'email' => "author$i@example.com", 'password' => 'unused']);
        }
        for ($i = 1; $i <= 60; $i++) {
            $post = Post::create([
                'user_id' => $i % 5 + 1,
                'title' => "Post $i & <title>",
                'body' => str_repeat("Paragraph $i of plain text with an é in it. ", 6),
                'published_at' => Carbon::now()->subHours($i * 7),
            ]);
            for ($c = 0; $c < $i % 5; $c++) {
                Comment::create(['post_id' => $post->id, 'body' => "Comment $c on post $i"]);
            }
        }
    }
}
