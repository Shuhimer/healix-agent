# 0018. File monitors poll

Status: accepted

## Situation

File notifications differ between systems and are missing on network file
systems and in many containers.

## Decision

File and log monitors look at size, time and identity at their interval and read
only what is new. Rotation and truncation are recognised.

## Consequences

The same behaviour everywhere and no lost notifications. A change is seen up to
one interval late.
