# 0047. Images in a conversation

Status: accepted

## Situation

People show a screenshot or a drawing more easily than they describe it. An
image is large, every request of a conversation sends it again, many models do
not take any, and a service that refuses one refuses every later request with it
too.

## Decision

- `@shot.png` attaches an image by the rules of any other file. The `read` tool
  can look at one as well. PNG, JPEG, GIF and WebP are recognised by content.
- An image is part of a message of the user. Chat Completions allows only text in
  the result of a tool, so an image that was read follows after the results, with
  every service.
- Messages hold name, type, size and hash. The bytes are in the table `images`, once
  per session. They are deleted with the session, copied into a branch and part
  of a backup of the database. Events and the export of a session have no bytes.
- What is sent is made from the same bytes each time, so requests still begin like
  the one before ([ADR 45](0045-requests-that-a-cache-can-reuse.md)). A file that
  changes later changes nothing.
- One image has up to 3.75 MB (5 MB in Base64) and 8000 pixels on a side, a
  conversation up to 20 of them and 15 MB. These are limits of Claude and of
  services that offer it, used for all. Nothing is resized.
- `supports_images` of a provider says whether its models take images. Without it:
  yes for `openai` and `anthropic`, no for `openai_compatible`, where some servers
  refuse them and others ignore them silently.
- If a request with images is refused, it is tried again without those that no
  model has answered yet, then without any. If that helps, they are marked in the
  conversation, the person is told, and text stands in their place from then on.
  If it does not help, they were not the reason and stay.
- OpenAI is asked for `detail: high`. The default of its newer models is the full size,
  which costs up to 30,000 squares and refuses what is larger.

## Estimate of tokens

`⌈width / 28⌉ × ⌈height / 28⌉`, at most 4784: what Claude's documentation says for its
newer models. Older ones stop at 1568. OpenAI counts squares of 32 pixels, for most
models at most 2500 at this detail, times a factor of the model (1.2 in the example of
its documentation). Of other servers nothing is known. The real number is shown
as the service reports it.

## Not chosen

- Files beside the database: retention, branches, backups and a crash between two
  writes would each need care of their own.
- Images inside the result of a tool where the service allows it: one form for all
  is easier to get right.
- Making images smaller: that needs decoders for data from anywhere.

## Consequences

Redaction does not look into images: a password in a screenshot goes to the
service, as does what a camera wrote into the file. Compacting takes images out of
the context, and only the summary tells what they showed; the bytes stay in the
database until the session is deleted. Several new images in one prompt are left
out together if one of them is refused.
