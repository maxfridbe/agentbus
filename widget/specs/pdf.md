# pdf

A PDF sent as a file (`x-kind: file:NAME.pdf`), the bytes as the body, at most 25 MB. The panel draws its pages itself
(in Rust, no outside program), so it reads the same on every platform.

How it is shown:

- In the message list: a file card (its name); opened, its first page as large as the viewer allows.
- Pages: PREV and NEXT on the viewer's side bar (the page and the count over them), Page Up / Page Down, or a swipe
  across the page while it fits. Another page keeps the zoom and where it was panned to (reading down a column).
- Zoom and pan as a picture's (see image-common): pinch, double tap, the wheel, drag; the page is drawn again sharper
  when zoomed in.
- Text is not selectable and links are not followed; forms, annotations and attachments are drawn as they look, not
  worked.

The person can OPEN it in another app, SAVE it (as a picture's) and SHARE or FORWARD it.
