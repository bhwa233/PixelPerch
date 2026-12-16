# AccessKit Windows adapter

This is the Windows adapter for [AccessKit](https://accesskit.dev/). It exposes an AccessKit accessibility tree through the UI Automation API.

spark233 vendors version 0.35.2 with a patch in `src/node.rs` to expose
`UIA_IsOffscreenPropertyId`. It intersects node bounds with ancestor clipping
bounds, scroll viewports and the root window. The existing property-change
machinery also reports changes to this value. GPUI's settings scroll container
uses `Role::ScrollView` to expose its viewport bounds.
