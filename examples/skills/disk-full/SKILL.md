---
name: disk-full
description: Find what fills a disk and free space without losing data
version: 1
tools: [exec, shell]
max_risk: R1
---
Use this when a disk is above its limit or programs report "no space left".

1. Find the file system and how full it is.

   ```sh
   df -h
   df -i
   ```

2. Find the largest directories on it. Stay on one file system.

   ```sh
   du -xh --max-depth=2 /var
   ```

3. Deleted files that a program still has open use space too.

   ```sh
   lsof +L1
   ```

4. Name the causes with their sizes and propose what to remove, oldest logs and
   caches first. Do not delete anything yourself; data of databases and
   containers is never a candidate.
5. After somebody has freed space, check `df -h` again and confirm that the
   monitor is well.
