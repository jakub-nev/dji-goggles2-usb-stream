# Goggles 2 Stream: Fit or Fill (short design)

Date: 2026-12-04. Status: approved by the owner on 2026-12-04 ("ok, lets try that").

## Intent
Today a source whose shape isn't 16:9 shows with black bars in the goggles: an ultrawide monitor, a 4:3 or resized window. Pilots should be able to fill the goggles' screen instead, accepting that the edges are cut off.

## Approaches
- **A. Fit or Fill, one choice in Advanced (chosen).**
  - Fill crops the source to 16:9 around its centre, using the video processor's source rectangle: no extra GPU work and no added delay.
  - The trade-off: simulators' on-screen readouts near the edges can be cut off, so Fit stays the default.
- **B. Drag a region on the screen.** Most flexible, but much more window work. Later, if pilots ask.
- **C. Stretch to fill.** Distorts the picture. Dropped.

## Design
- **Advanced:** a choice between "Fit – whole picture, black bars" (default) and "Fill – full screen, edges cut off". It's remembered as `picture=fit|fill` in settings.txt, and changing it applies at once, as the frame rate does.
- **Fill:** the centred part of the source with the goggles' 16:9 shape (`fill_rect`, next to `fit_rect`) is scaled to the whole 1920×1080. Fit is unchanged.
- **Nothing else changes:** whole screens of 16:9 look the same in both modes.
- **Developer command line:** `--picture fit|fill`.

## Left to the builder
The exact layout of the Advanced choice, and the rounding of the crop rectangle.
