//! The frontend-design skill: one core that is always loaded with it, and parts for each kind of
//! interface that are loaded only when the work calls for them.
//!
//! It is written for models of every size. A large model has taste and needs reminding; a small one
//! needs numbers it can copy, a fixed order of work, a list of what not to ship and a check that
//! does not depend on its own judgement (the design_check tool). So wherever a rule could be a
//! number, it is one.

pub struct Part {
    pub name: &'static str,
    /// When to load it, shown in the list at the end of the core.
    pub when: &'static str,
    pub body: &'static str,
}

pub const DESCRIPTION: &str = "Any work on a user interface: websites, landing pages, web apps, dashboards, phone and desktop apps, forms, emails, and restyling or reviewing one. Gives exact sizes, colours and rules to follow, and a checker to run before finishing";

pub const CORE: &str = r##"# Design the interface on purpose

For anything people look at and touch: websites, web apps, phone and desktop apps, dashboards, forms, emails. Work through the steps in order. Where a step gives a number, use that number unless the project already has its own.

## Step 1. Look before you draw
- Find what exists: `DESIGN.md`, theme and token files (Tailwind config, `globals.css`, a theme file, CSS variables), the components folder, and two or three finished screens.
- If the project already has a look, that look wins. Reuse its components, tokens and names. Do not add a second button style, a new grey or another font.
- Use what it is built with: its framework, styling method, component library and icon set. Do not add a UI library to a project that has one.
- If nothing exists yet, you decide the look in step 2 and write it down in step 3.

## Step 2. Decide in five lines, before any code
Write these to the user in a few lines. Decide yourself; ask only if the user said they want to choose.
1. **Who and job**: who uses this screen, and the one thing they came to do. That thing gets the most weight.
2. **Where**: phone, desktop or both. Touch, mouse or both. Used for hours every day, or once.
3. **Tone**, one of: calm and precise / dense and technical / warm and friendly / bold and editorial / playful / quiet and luxurious / plain and utilitarian.
4. **Density**: comfortable (marketing, consumer, reading) or compact (tools, tables, dashboards).
5. **One signature**: a single distinctive thing carried through the whole design: a typeface, a colour, a shape, a layout move. One, not three.

Then load the parts that fit the work (the list is at the end).

## Step 3. Set the tokens once, then use only tokens
If the project has none, define these as CSS variables or in the theme before building any component. Write the decisions (tone, fonts, colours, scales, component rules) on one short page, `DESIGN.md`, in the project root, so later sessions keep the same look, and tell the user you added it. If `DESIGN.md` exists, follow it, and add to it when you add a rule.

**Type**
- Sizes in px: 12, 14, 16, 20, 24, 32, 48, and 64 for one big headline. Body text is 16 (14 in compact tools). Nothing under 12, anywhere.
- Line height: 1.5 for body, 1.3 for 20 to 32, 1.1 for 48 and up. Big headlines: letter-spacing -0.02em. Small all-capital labels: +0.06em.
- Weights: 400 for text, 500 or 600 for emphasis and buttons, 600 or 700 for headings. Three weights at most.
- Reading text is 45 to 75 characters wide: `max-width: 65ch`.
- Two families at most. Choose to fit the tone instead of taking the default:
  - precise, technical: Geist, IBM Plex Sans, Inter Tight; for code JetBrains Mono or Geist Mono
  - friendly: Figtree, Plus Jakarta Sans, DM Sans, Nunito Sans
  - editorial: Fraunces, Newsreader or Instrument Serif for headings, with Source Sans 3 or Inter for text
  - bold: Bricolage Grotesque, Space Grotesk or Archivo for headings
  - quiet luxury: Cormorant Garamond or Playfair Display for headings, a plain sans for text
  - dense tools and native apps: the system font (`system-ui`)
- Load only the weights you use. Numbers in tables and counters: `font-variant-numeric: tabular-nums`.

**Space**
- One scale in px: 4, 8, 12, 16, 24, 32, 48, 64, 96. Nothing in between.
- Closeness means belonging. Space inside a group is smaller than space between groups: for example 8 inside a group, 24 between groups, 64 to 96 between sections of a page.
- Page padding: 16 on phones, 24 on tablets, 32 or more on desktop. Content width: 1120 to 1280 for layouts, 640 to 720 for reading.

**Colour**
- Work in roles, not in colours: `background`, `surface` (cards and panels), `border`, `text`, `text-muted`, `accent`, `on-accent` (text on the accent), `danger`, `warning`, `success`. Components use the roles, never a raw value.
- Neutrals carry a little of the brand hue H. Light theme: background `hsl(H 20% 98%)`, surface `hsl(H 20% 100%)`, border `hsl(H 15% 88%)`, muted text `hsl(H 8% 40%)`, text `hsl(H 15% 12%)`. Dark theme: background `hsl(H 15% 8%)`, surface `hsl(H 13% 12%)`, border `hsl(H 10% 20%)`, muted text `hsl(H 8% 65%)`, text `hsl(H 10% 93%)`.
- One accent. It marks the main action, links, the selected item and focus: about a tenth of the screen. If everything is the accent, nothing is.
- Contrast: text at least 4.5 to 1 against what is behind it, muted text included. 3 to 1 is enough for text of 24px and up, icons and the borders of fields.
- Never use colour alone to say something: add an icon, a word or a shape.
- Danger, warning and success have their own colours and are never the accent.

**Shape and depth**
- Corners: pick one family, sharp (2 to 4), soft (6 to 10) or round (12 to 16), plus fully round for pills and avatars. A box inside a box has a smaller radius: outer radius minus the padding.
- Borders are 1px in the border colour. Shadows: two levels at most, `0 1px 2px rgb(0 0 0 / .06)` for things that sit on the page and `0 8px 24px rgb(0 0 0 / .12)` for things that float (menus, dialogs). A border or a shadow, rarely both. In a dark theme, show height with a lighter surface instead of a shadow.
- Layers: 10 dropdown, 20 sticky, 30 overlay, 40 dialog, 50 toast.

## Step 4. Lay it out
- Start from the content and the job, not from a template. Put things in order of importance, then make size say that order: one thing clearly biggest, a few medium, the rest small. Squint at it: if nothing stands out, the order is missing.
- Line things up on a few shared edges. Left-align text. Centre only short things: a headline, an empty state, a dialog.
- Group with space and type before reaching for boxes. No cards inside cards.
- Build the smallest screen first, then let it grow: one column on phones, more columns from about 640, 768, 1024 and 1280. Nothing scrolls sideways at 320 wide. Use `min()`, `clamp()`, grid `minmax()` and wrapping instead of fixed widths.
- Things that differ should look different. Not every section is the same grid of three.

## Step 5. Build every component with every state
- Heights: controls 40 on desktop, 32 in compact tools, 48 for the main action on phones. Anything touched with a finger is at least 44 by 44, with 8 between neighbours.
- Buttons: one primary per view (filled with the accent), then secondary (outlined or tinted) and tertiary (text only). The label is a verb and a thing, "Save changes", not "OK" or "Submit". A destructive button is the danger colour and never the default.
- Every control has: default, hover, focus-visible (a 2px ring in the accent, offset 2px), pressed, disabled, loading. Never remove a focus outline without putting something in its place.
- Every screen that shows data has: loading (a skeleton shaped like the content, not a lone spinner), empty (say what will be here and offer the first action), error (what happened in plain words, and what to do), and too much (a very long name, a thousand rows, a missing image). Try it with real, awkward content.
- Answer every action within a tenth of a second, confirm what worked, and prefer undo to "Are you sure?".
- Icons: one set, one line weight, sized 16, 20 or 24, with a word beside them unless the meaning is universal. No emoji as icons.
- Images: give width and height (or `aspect-ratio`) so the page does not jump. Real images of the real thing, or none.

## Step 6. Words
Real words, specific to this product. A headline says what it does and for whom. A button says what will happen. An error says what went wrong and how to fix it, without blame. Sentence case for headings and buttons.
Never: "Welcome to our platform", "Unlock the power of", "Seamless", "Elevate", "Supercharge", lorem ipsum, or invented numbers, reviews, customer names and logos. If real proof was not given to you, leave that section out and tell the user what would fill it.

## Step 7. Movement
Only to explain a change: where something came from, or that an action worked. 150ms for small things, 250ms for panels and dialogs. Ease out for things arriving. Animate `transform` and `opacity` only. Honour `prefers-reduced-motion`. No bounce, no endless pulsing, no taking over the scroll, no entrance show that delays reading.

## Step 8. Usable by everyone
- Real elements: `button` for actions, `a href` for going somewhere, a `label` for every field, one `h1` and headings in order, `nav`, `main`, `header` and `footer`, lists as lists, tables as tables.
- Everything works from the keyboard in a sensible order. A dialog keeps focus inside, closes on Escape and gives focus back to where it was.
- `alt` on images (empty for decoration), `aria-label` on buttons that hold only an icon, `lang` on the page. Never block zoom.
- It still works at 200% zoom and with text twice as long.

## Do not ship these
They are what makes an interface look machine-made. When you notice yourself reaching for one, make a specific choice instead.
- A purple gradient running to pink or blue. Gradient-filled headline text. Glowing blobs behind a hero.
- Everything centred. Three identical cards with an icon each. A page of hero, features, testimonials, pricing and call to action with nothing specific in any of them.
- Blurred glass on everything. A heavy shadow on every box. A coloured stripe down one side of a rounded card. Cards inside cards.
- The same large radius on every corner and the same padding on every section. Badges in every colour of the rainbow. A tiny capital label above every heading.
- Emoji as icons. Rockets and sparkles. "AI-powered" as the pitch.
- Grey text too pale to read. Grey text on a coloured background. Pure black on pure white.
- A dark theme with neon accents chosen only because it looks "tech".
- Invented numbers, logos and reviews.

## Step 9. Check before you say it is done
1. Run the `design_check` tool on the project or the folder you changed. Fix every MUST FIX and SHOULD FIX and run it again until they are gone. Treat CONSIDER as real unless the design truly needs the thing.
2. Look at the real page. Start the project and run `design_check` again with `url` set to its address (or to the HTML file). It opens the page in a real browser at phone and desktop width, reports sideways scrolling, script errors, faint text and small tap targets, and saves a picture of each. Fix what it reports by changing the lines that cause it, not by rewriting the file, and run it again. Then open both pictures with `view_image` if you can see images, and look for: cramped or uneven spacing, edges that do not line up, anything cut off, and whether one thing is clearly the most important. If no browser is found, say so in your report.
3. Answer honestly:
   - Is the main action obvious within three seconds?
   - Does every size, space and colour come from the tokens?
   - Does every state exist: hover, focus, disabled, loading, empty, error?
   - Does it work at 320 wide, and with the keyboard alone?
   - Is every word real and specific?
   - Which part would make someone guess a machine made it? Change that part.
4. Tell the user: the tone and signature you chose, what you checked and how, and what you could not check (for example, that you could not look at the page).

## Parts
Load the ones that fit, with the skill tool, as `frontend-design/<part>`. Load a part before building that kind of thing; more than one is fine.
"##;

pub const PARTS: &[Part] = &[
    Part {
        name: "landing",
        when: "a marketing site, landing page, home page or portfolio",
        body: r##"# Landing and marketing pages

**One page, one goal.** Decide the single action you want (sign up, book, buy, download) before anything else. It appears in the top bar, in the first screen and again at the end, with the same words each time.

**The first screen** holds four things and no more: a headline that says what this is and for whom in ten words or fewer, one sentence of support, the main action, and the product itself: a real screenshot, a working demo, an example of what it makes. Not an abstract illustration, not a stock photo.
- Headline size: `clamp(2.25rem, 4vw + 1.25rem, 4.5rem)`, line height 1.05 to 1.1, at most about 20 characters per line.
- Supporting sentence: 18 to 20px, muted, at most 60 characters per line.

**The order of the page follows the visitor's questions**: What is it? Does it solve my problem (show it working)? Why should I believe you? What does it cost? How do I start? Leave out any section you have no real content for.

**Proof must be real.** Testimonials, customer logos, user counts and ratings only if the user gave them to you. If they did not, leave the section out and say in your report what would strengthen the page.

**Rhythm.** Alternate airy and dense sections, and change the layout from one section to the next: text beside an image, then a full-width band, then a grid of unequal boxes. Between sections: 64 to 96 on phones, 96 to 160 on desktop. A grid of boxes of different sizes only when each box has real content.

**Top bar**: logo, at most five links, one action. Sticky only on a long page. On phones, a menu button with large targets, and the action stays visible.

**Pricing**: four plans at most, one marked as recommended, features in the same order in each, the price the largest thing in the card, and what happens after clicking stated plainly.

**Footer**: real links (product, company, legal, contact), not filler columns.

**Speed is part of the design.** Hero image under 200 KB in a modern format with width and height set; images below the first screen load lazily; at most two font files, preloaded; nothing that shifts the layout as it loads.

**For search and sharing**: a real `<title>`, a description, one `h1`, and a share image.

**Give the page one thing to remember**: an unusual headline typeface, a strong crop of the product, a single bold colour field, a hand-drawn detail. If the page could belong to any company once the logo is swapped, it is not finished.
"##,
    },
    Part {
        name: "web-app",
        when: "a web application, admin panel or tool people work in",
        body: r##"# Web applications

**Density is compact**: body 14, controls 32 to 36 high, table rows 36 to 44, padding of 8 to 12 inside rows and 16 to 24 inside panels. People use this for hours; show them more and decorate less.

**The frame.** A sidebar 240 to 280 wide (it can fold to 56 to 64 with icons only) or a top bar 56 to 64 high. On phones: a bar of up to five destinations at the bottom, or a drawer. Content has a maximum width (1200 to 1440 for tables, 720 for forms and settings) so it does not stretch across a wide screen.

**Where am I?** The current place is marked in the navigation, the page has a title, and anything more than two levels deep has breadcrumbs. Seven top-level places at most; group the rest.

**Every page has the same anatomy**: the title on the left and that page's main action on the right; filters and search below; then the content. Keep it identical from page to page.

**Feedback**
- Update the screen straight away and undo it if the request fails.
- Small confirmations appear as a toast in one fixed corner and leave after about five seconds. Anything the user must act on stays on the page instead.
- Errors appear next to what caused them.
- While loading, show a skeleton in the shape of what is coming.

**Dialogs, drawers, pages**
- A dialog is for one short task: up to 560 wide, a title that names the task, the main action at the bottom right, Escape closes it.
- A drawer from the side is for looking at one item while the list stays visible.
- A long form gets its own page.
- Deleting something names the thing: "Delete invoice 1042?", with the button "Delete invoice", in the danger colour.

**Settings**: grouped under headings, with either one Save button per group or automatic saving with a visible "Saved". Pick one way for the whole app.

**Empty states teach.** The first time a list is empty, say what will appear here and put the action that creates the first one right there.

**Keep the user's place.** Filters, sorting, the selected tab and the page number live in the address, so that Back and sharing a link both work.

**Long lists**: pages or a list that draws only what is on screen; headers that stay put; a checkbox per row with actions for the selection appearing above the list.

**Keyboard**: shortcuts for what people do most, shown in tooltips and menus. A large app has a command box on Ctrl or Cmd K.

**What cannot be done**: show it disabled with the reason on hover or beside it, instead of hiding it or letting it fail.
"##,
    },
    Part {
        name: "mobile-web",
        when: "a site or web app that must work well on phones (mobile first, responsive)",
        body: r##"# The web on phones

**Design at 360 to 390 wide first**, check 320, then widen. Add columns where the content asks for them (about 640, 768, 1024, 1280), not at device names. Use container queries for components that live in different widths.

**The thumb.** The main actions sit in the lower half of the screen. A screen with one main action keeps it in a bar fixed to the bottom. Leave room for the phone's own edges: `viewport-fit=cover` in the viewport tag and `padding-bottom: env(safe-area-inset-bottom)` on anything fixed to the bottom.

**Touch**
- Targets 44 to 48 high and wide, with 8 between them.
- Nothing depends on hover. Put hover styles inside `@media (hover: hover)`.
- Give an instant pressed state (`:active`), and set `touch-action: manipulation` on controls.
- A swipe always has a visible button that does the same thing.

**Fields**
- Text inside fields is at least 16px, or iPhones zoom the page when the field is tapped.
- Set `type`, `inputmode`, `autocomplete` and `enterkeyhint` so the right keyboard comes up and details fill themselves in.
- When the keyboard opens, the field being typed in stays visible.

**Height**: use `100dvh`, not `100vh`, which is cut off by the browser's bars.

**Navigation**: a bottom bar for up to five places, or a menu. Three links do not need a menu button; show them. Back always does what the user expects.

**Wide things on a narrow screen**
- A table becomes a list of cards, or keeps its most important columns and scrolls sideways inside its own box. The page itself never scrolls sideways.
- A dialog becomes a full-screen sheet or a sheet rising from the bottom.
- Side-by-side columns stack, most important first.

**Type and space**: body 16, headlines with `clamp()`, page padding 16.

**Images**: `srcset` and `sizes` so phones download small files, lazy loading below the first screen, width and height always set.

**Speed**: phones are slower and so are their connections. Send less script, show a skeleton at once, and keep what the user typed if the connection drops.

**Check** at 320, 390 and 768 wide, in both directions the phone can be held, and with the largest system text size.
"##,
    },
    Part {
        name: "native-mobile",
        when: "an iOS or Android app: Swift, Kotlin, React Native, Flutter, Expo",
        body: r##"# Phone apps (iOS and Android)

**The platform comes first.** iOS follows Apple's Human Interface Guidelines; Android follows Material 3. Use the platform's own components and ways of moving around. Do not make an Android app look like an iPhone app or the reverse. With React Native or Flutter, adapt per platform (`Platform.select`, adaptive widgets) where the two differ: navigation, back, switches, date pickers, alerts.

**Units and sizes**: points on iOS, dp on Android, never raw pixels. Touch targets 44 by 44 pt on iOS and 48 by 48 dp on Android. Spacing on a grid of 8, with 4 for fine adjustment.

**Type**: the system font (San Francisco, Roboto) through the platform's text styles, so text grows with the user's setting (Dynamic Type on iOS, sp units on Android). Body is 17 pt on iOS and 16 sp on Android. Test at the largest text size: nothing may be cut off or overlap.

**Moving around**
- iOS: a tab bar at the bottom with up to five tabs, a navigation bar with the title on top, and a swipe from the left edge to go back.
- Android: a navigation bar at the bottom with three to five places (a rail on tablets), a top app bar, and the system Back gesture always working.
- A sheet for a short side task. A full screen for a real task.

**Edges**: respect the notch, the status bar and the home indicator (`SafeAreaView`, safe area insets, `WindowInsets`). On Android, draw edge to edge and pad for the system bars.

**Keyboard**: it must never cover the field being typed in (`KeyboardAvoidingView`, `imePadding`). Choose the right keyboard type and return-key action, and set autofill hints.

**Lists**: use the kind that draws only what is visible (`FlatList`, `LazyColumn`, `ListView.builder`). Pull to refresh where data can change. A swipe action always has a visible alternative.

**States**: loading, empty, error with a retry, and offline (say so, and keep showing what was last loaded). A light tap of haptic feedback for meaningful moments only.

**Movement**: the platform's own transitions, 200 to 350ms. Respect Reduce Motion.

**Colour**: support light and dark with named colours, not fixed values. Text contrast 4.5 to 1 in both.

**Icons**: SF Symbols on iOS, Material Symbols on Android, or one consistent set on both.

**For screen readers**: a label on every control (`accessibilityLabel`, `contentDescription`, `Semantics`), the right role, and a reading order that makes sense with VoiceOver and TalkBack.

**Permissions**: ask at the moment it is needed, after explaining why in your own words, never at first launch.

**Speed**: scrolling stays smooth, images are sized and cached, and the first screen appears before the data does.

The `design_check` tool reads web markup and styles only. Check native screens by hand against this page.
"##,
    },
    Part {
        name: "desktop",
        when: "a desktop app: Electron, Tauri, WinUI, WPF, macOS, Qt, GTK",
        body: r##"# Desktop apps

**It is a tool used for hours.** Compact density: text 13 to 14, controls 28 to 32 high, list rows 24 to 32. A mouse is precise, but keep anything clickable at least 24 high.

**Behave like the system it runs on**
- Menus: in the menu bar on macOS, inside the window on Windows and Linux.
- Shortcuts: Cmd on macOS, Ctrl elsewhere, and the standard ones mean the standard things (save, undo, find, close, quit, preferences).
- Window buttons on the side the system puts them. With a custom title bar: a draggable area, the buttons in the right place, double-click to maximise.
- The system font, the system's light or dark setting, and its accent colour where the platform offers one.

**Layout**: panes side by side (sidebar, list, detail) with draggable dividers that remember where they were left. Set a minimum window size, remember size and position between launches, and make good use of anything from 800 wide to a very wide screen.

**Keyboard first**
- Every command has a shortcut, shown beside it in menus and in tooltips.
- Tab moves through controls; arrow keys move within lists, trees and grids.
- Right-click opens a menu of what can be done to the thing under the pointer.
- Shift and Ctrl or Cmd select several items. Drag and drop works where a person would try it.
- Undo and redo work everywhere.

**Hover exists here**: icon buttons get a tooltip after about half a second naming the action and its shortcut. Nothing is reachable by hover alone.

**Selection and focus are different things** and look different. The selection dims when the window is not the active one.

**Leave the web's habits behind**
- The window does not scroll as one page; each pane scrolls on its own.
- Buttons keep the normal arrow pointer, as native apps do.
- Text in buttons, tabs and menus cannot be selected by dragging; text a person would want to copy can.
- No loading skeletons for things that are already on the disk. Open instantly.

**Long work**: show progress, allow cancelling, keep the window usable, and notify through the system when finished if the window is in the background.

**Settings**: a preferences window or page laid out the way the platform does it, with changes applied at once where that is safe.

**Sharp at every scale**: vector icons, and check at 100%, 150% and 200% display scaling.
"##,
    },
    Part {
        name: "forms",
        when: "a form: sign-up, sign-in, settings, checkout, anything with fields",
        body: r##"# Forms

**Layout**: one column. The label sits above its field and stays visible. A placeholder is only an example of the format, never the label. Group related fields under a short heading. A long form becomes steps, with progress shown and answers kept when going back.

**Ask for less.** Remove every field you can do without. Mark the few optional ones "(optional)" instead of putting stars on the required ones.

**Fields**
- Height 40 to 48, text 16px, width that hints at the length of the answer (a postcode field is short).
- The right `type`, `inputmode` and `autocomplete` value: `email`, `name`, `tel`, `street-address`, `postal-code`, `one-time-code`, `current-password`, `new-password`, `cc-number`.
- Help text goes under the label in the small muted style, still at 4.5 to 1.

**Choosing**
- Up to five choices: radio buttons, all visible.
- More: a select. Many: a box you can type in to search.
- Yes or no: a checkbox. A switch only when it takes effect at once, without a Save button.
- Dates: the platform's own picker; for a date of birth, three plain fields.

**Checking the answers**
- Check a field when the user leaves it, not on every key. Once an error shows, clear it the moment it is fixed.
- The message goes directly under the field, with an icon and a border in the danger colour, and says how to fix it: "Enter an email address like name@example.com", not "Invalid input".
- Tie the message to the field with `aria-describedby` and set `aria-invalid`.
- On sending, move focus to the first field with an error. A long form also lists the errors at the top as links.
- Never empty what the user typed.

**Sending**
- Keep the button enabled and explain what is missing when pressed, or if it is disabled say why next to it.
- While sending, the button shows it is working and cannot be pressed twice.
- Afterwards say what happened and what comes next.
- Enter sends the form. Tab order follows the visual order.

**Passwords**: a show and hide control, the rules stated before typing, pasting allowed, and room for password managers to do their work.

**Dangerous actions**: say exactly what will be lost. For the largest ones, ask the user to type the name of the thing.
"##,
    },
    Part {
        name: "data",
        when: "a dashboard, table, chart or report",
        body: r##"# Dashboards, tables and charts

**A dashboard answers two questions first: is everything all right, and what needs me?** At the top, three to five key numbers, each compared with something (last week, the target). Under them, how those numbers are moving. Under that, the detail. Not a wall of equal boxes.

**A number box**: a small label, the number large (24 to 32, tabular figures), and the change with an arrow, a sign and a colour, so it never depends on colour alone. A small trend line if it helps.

**Tables**
- Text aligns left. Numbers align right, with tabular figures and the same number of decimals down the column.
- Header: 12 to 13, medium weight, muted, and it stays in place when scrolling.
- Rows 40 to 48 high (32 to 36 compact), separated by a light line or by alternating tint, not both. The row under the pointer is highlighted.
- The first column says what the row is, and stays in place when scrolling sideways.
- Sortable columns show which one is sorted and in which direction.
- Long text is cut with an ellipsis and shown in full on hover or tap.
- Actions sit at the end of the row: two visible at most, the rest in a menu.
- Status is a dot or icon with a word, not a colour alone.
- It has loading, empty and error states, and pages or draws only the visible rows when there are many.
- On phones: cards, or the most important columns with the rest behind a tap.

**Choose the chart by the question**
- How did it change over time? A line. Bars when there are only a few periods.
- How do these compare? Horizontal bars, sorted.
- What share is each? A stacked bar, or a ring with four slices at most. No pies with many slices.
- How is it spread? A histogram. How are two things related? A scatter.
- Never 3D. Two different scales on one chart only when unavoidable.

**Drawing charts**
- Bars start at zero.
- Axes are labelled with units. Grid lines are few and faint.
- With up to four lines, label each line at its end instead of using a legend.
- Six colours at most; group the rest as "Other". Colours must be tellable apart by people who cannot separate red from green, so vary lightness and add labels or shapes.
- The same thing has the same colour on every chart.
- Hover or tap shows exact values.

**Numbers as people read them**: 1.2k, $1,240.00, 12 Mar, "2 minutes ago". Say the time zone and when the data was last updated.

**Filters** (date range first) sit at the top, apply to everything below, and live in the address.

**No data yet**: explain why and what will make it appear, instead of drawing a flat line at zero.

**For people who cannot see the chart**: a one-sentence summary of what it shows, and the numbers available as a table.
"##,
    },
    Part {
        name: "content",
        when: "long reading: a blog, article, documentation or help centre",
        body: r##"# Pages for reading

**The text column**: 60 to 75 characters wide (`max-width: 68ch`), body 17 to 20px, line height 1.6 to 1.7. Paragraphs are separated by a gap of one line, with no first-line indent.

**Headings**: clear steps (about 1.5 times body for h2, 1.25 times for h3), with more space above than below so each heading belongs to what follows it. `text-wrap: balance` on headings, `text-wrap: pretty` on paragraphs.

**Links** are underlined, or clearly marked in some way that is not colour alone.

**Code**: a mono font at 0.9em on a faint tint. A block scrolls sideways inside itself, has a copy button, and its colours work in both light and dark.

**The other pieces**: lists with comfortable gaps; quotes set apart with a rule or indent; tables that scroll inside their own box; at most three kinds of callout (note, warning, tip), each a tint with an icon; images with captions. A figure may be wider than the text column.

**Documentation adds**
- Sections in a list on the left, "on this page" on the right, search where it is seen first.
- Previous and next at the bottom, a link icon on each heading, and breadcrumbs.
- On phones, the section list moves into a drawer.
- Every page starts by saying what it covers. Steps are numbered. Commands and code can be copied in one click.

**Articles add**: the date, the author and the reading time at the top.

**Care with the letters**: real quotation marks and dashes, no hyphenation in interface text, and no single word left alone on the last line of a heading.

**Dark reading**: off-white text (about 90% light) on a very dark grey (about 8% light), not pure white on black.

**Leave the reader alone**: no pop-ups over the text, no sticky bars that eat the screen, nothing that moves beside the text.
"##,
    },
    Part {
        name: "commerce",
        when: "a shop: product lists, product pages, cart, checkout, pricing",
        body: r##"# Shops and checkout

**Product lists**: two columns on phones, three or four on desktop. Every image the same shape (square or 4 by 5). Under each: name, price, the main variation, and a rating only if real. Filters sit in a sidebar on desktop and a sheet on phones; chosen filters show as removable chips with the number of results. Sorting is always available.

**Product page**
- Large images with thumbnails and zoom.
- Name, then price. A sale shows the old price struck through beside the new one.
- Options (size, colour) are visible buttons, not a dropdown, with unavailable ones shown as unavailable.
- The main button, "Add to cart", stays fixed at the bottom on phones.
- Delivery time, cost and returns are stated next to the button.
- Details, materials and reviews follow in sections.

**Cart**: quantities can be changed in place, removing an item can be undone, and the total, with delivery and tax estimated as early as possible, is always in view. No costs that appear only at the last step.

**Checkout**
- No account required.
- Few steps, in order: contact, delivery, payment, with progress shown.
- Everything fills itself in: correct `autocomplete` values, the address looked up where possible, numeric keyboards for numbers.
- Apple Pay, Google Pay and similar come first when available.
- The order summary stays visible throughout.
- An error keeps everything that was typed and says exactly which field and why.
- Near the pay button: which cards are accepted, and one honest line about security.

**Prices**: formatted for the buyer's country and currency, with what is included (tax, delivery) stated.

**Afterwards**: the order number, what happens next and when, and that an email is on its way.

**Never**: invented urgency or countdowns, "only 2 left" that is not true, extras ticked in advance, fees hidden until the end, or a cancel path harder than the sign-up path.
"##,
    },
    Part {
        name: "motion",
        when: "animation and transitions beyond the basics",
        body: r##"# Movement

**Each animation needs a reason**: showing where something came from or went, confirming an action, keeping the user's place during a change, or, rarely, drawing attention. If you cannot name the reason, leave it out.

**How long**
- 100 to 150ms: hover, press, tooltips, switches.
- 200 to 250ms: menus, popovers, small panels.
- 250 to 350ms: dialogs, drawers, changes of page.
- Leaving is about a fifth faster than arriving.

**How far**: a short way. Slide 4 to 12px. Scale from 0.96, never from 0.

**Which curve**
- Arriving: `cubic-bezier(0.16, 1, 0.3, 1)` (fast, then settling).
- Leaving: `cubic-bezier(0.7, 0, 0.84, 0)`.
- Moving from one place on screen to another: `cubic-bezier(0.65, 0, 0.35, 1)`.
- Linear only for spinners and progress bars.

**What to animate**: `transform` and `opacity` only. For a change of size or position, use the View Transitions API or your animation library's layout animation instead of animating width, height, top or left.

**Rules of behaviour**
- A menu or popover grows from the thing that opened it (`transform-origin`).
- The user can act during an animation; nothing waits for one to finish.
- A list may arrive one item after another, 30 to 50ms apart and 300ms in all, and only the first time.
- Things revealed by scrolling appear once, gently (opacity and 8 to 16px), and nothing needed is hidden until scrolled to. Never take control of the scroll.

**Waiting**
- A spinner appears only after 300ms, so quick things do not flash.
- A skeleton has a slow, faint shimmer, about 1.5 seconds per pass.
- Anything over three seconds gets a progress bar that shows how far, if that is known.

**Small touches**: a button presses in to 0.98; a tick draws itself; a number counts up once, briefly.

**People who asked for less motion** get fades instead of movement, or nothing:

```css
@media (prefers-reduced-motion: reduce) {
  *, *::before, *::after {
    animation-duration: 0.01ms !important;
    animation-iteration-count: 1 !important;
    transition-duration: 0.01ms !important;
    scroll-behavior: auto !important;
  }
}
```
"##,
    },
    Part {
        name: "theming",
        when: "design tokens, dark mode, a colour system or applying a brand",
        body: r##"# Tokens, themes and brand

**Three layers.** Raw values (`blue-600`), then roles (`accent`, `surface`, `text-muted`), then, only where needed, component values (`button-bg`). Components use roles. Name a token for its job, `--color-danger`, never for its look, `--red`.

**A skeleton that follows the system and lets the user override it**

```css
:root {
  color-scheme: light dark;
  --bg: hsl(220 20% 98%);       --surface: hsl(220 20% 100%);
  --border: hsl(220 15% 88%);   --text: hsl(220 15% 12%);
  --text-muted: hsl(220 8% 40%);
  --accent: hsl(220 80% 46%);   --on-accent: #fff;
  --danger: hsl(4 74% 46%);     --warning: hsl(36 92% 38%);   --success: hsl(150 62% 30%);
  --radius: 8px;  --space: 4px;
}
@media (prefers-color-scheme: dark) {
  :root:not([data-theme="light"]) {
    --bg: hsl(220 15% 8%);      --surface: hsl(220 13% 12%);
    --border: hsl(220 10% 20%); --text: hsl(220 10% 93%);
    --text-muted: hsl(220 8% 65%);
    --accent: hsl(220 90% 68%); --on-accent: hsl(220 15% 8%);
    --danger: hsl(4 90% 70%);   --warning: hsl(40 90% 62%);   --success: hsl(150 55% 58%);
  }
}
:root[data-theme="dark"] { /* the same dark values again */ }
```

Follow the system by default, let the user choose, remember the choice, and set the attribute in a small inline script in the head so the page does not flash the wrong theme.

**Dark is not light turned upside down**
- Background is a very dark grey (8 to 12% light), not black. Surfaces get lighter as they rise.
- Text is 87 to 93% light, not pure white.
- The accent becomes lighter and a little less saturated so it still reaches 4.5 to 1.
- Shadows nearly vanish; use lighter surfaces and thin borders instead.
- Check every state and every chart again in dark.

**From one brand colour to a scale**: eleven steps named 50 to 950, with lightness of about 97, 94, 86, 77, 66, 55, 45, 37, 29, 21 and 13 per cent, and less saturation at both ends. Use `oklch()` for evenly spaced steps where the browsers you support allow it. Text on the accent is white or near-black, whichever gives the higher contrast.

**Given a brand**: the accent comes from it, and the neutrals take a little of its hue. The brand colour is never used to mean danger or success. Brand fonts are for headings; check the text font is readable at 14 to 16.

**Tailwind**: put the roles in the theme as CSS variables (`@theme` in version 4, `theme.extend` in version 3). If the project uses shadcn-style names (`background`, `foreground`, `muted`, `primary`, `destructive`), keep them.

**More than colour**: radius, spacing, density and motion durations are tokens too, so a second brand or a compact mode is a change of values, not of components.

**People who need more contrast**: honour `prefers-contrast: more` with stronger borders and text, and do not remove borders or focus outlines in `forced-colors` mode. Draw focus with `outline`, which survives it.
"##,
    },
    Part {
        name: "email",
        when: "an HTML email or newsletter",
        body: r##"# HTML email

**Mail programs are old browsers.** Build the layout with tables, put styles inline, and use no script, no external stylesheet, and no reliance on flex, grid or web fonts. If the project uses MJML or React Email, write in that and let it produce the tables.

**Shape**: one column, 600px wide at most, fluid below that. Text 15 to 16px with line height 1.5, dark text on a white or very light background. A font stack that falls back to system fonts.

**One goal**: one main button, and the same link again as plain text for programs that hide images or styles.

**The button** is a table cell with a background colour and padding, at least 44 high, never an image.

**Images**: absolute addresses, a `width` attribute, and `alt` text always, because many programs block images until asked. Nothing important is said only in an image.

**Before it is opened**: a subject of 50 characters or fewer, and a hidden preview line that continues the subject instead of repeating it.

**Dark mode**: add `<meta name="color-scheme" content="light dark">`, avoid a logo that disappears on a dark background (give it a light plate or an outline), and check that colours forced to invert still read.

**Required for marketing mail**: an unsubscribe link that works in one click, and the sender's postal address. Send a plain-text version alongside.

**Size**: under 100 KB of HTML, because Gmail cuts off anything past about 102 KB.

**Know the worst case**: Outlook on Windows draws with Word's engine, so rounded corners and background images do not appear without extra markup. Design so it still looks right without them.

**Check** in Gmail, Outlook and Apple Mail, on a phone and on a computer, with images off.
"##,
    },
    Part {
        name: "terminal",
        when: "a command-line tool or full-screen terminal interface",
        body: r##"# Command-line and terminal interfaces

**Write for a person first.** Plain sentences, the most important thing first, a final line that sums up what happened. Offer a separate machine form (`--json`) instead of making the human form hard to read.

**Colour**
- Four meanings at most: error (red), warning (yellow), success (green) and one accent.
- Use the terminal's own 16 colours so the user's theme applies.
- Never colour alone: start the line with the word, "error:", "warning:".
- Dim for secondary detail, bold for headings.
- No colour at all when the output is not a terminal, or when `NO_COLOR` is set.

**Layout**: fit the width of the terminal and work at 80 columns. Line columns up with spaces. Keep boxes and rules rare. Shorten long paths in the middle.

**Progress**: for anything over a second, a spinner or bar on standard error, then one line of result. Offer `--quiet` and `--verbose`.

**Errors** say what failed, why, and what to do next, and exit with a code that is not zero. No stack trace unless asked for.

**Help**: one line of usage, then examples, then options in groups. The same verb means the same thing in every command. Suggest the nearest command for a typo.

**Questions**: show the default, `[Y/n]`, and provide a flag for every question so the tool can run unattended.

**Full-screen interfaces**
- The keys that work right now are listed at the bottom.
- Escape or q goes back. Arrows move, and so do h, j, k and l.
- The focused thing is unmistakable.
- It works at 80 by 24, redraws correctly when resized, and does not flicker.
- A mouse is optional, never required.
- Characters that may not exist in every font have a plain fallback, and wide characters are measured properly.
- The terminal is always restored on exit, including after a crash.
"##,
    },
    Part {
        name: "review",
        when: "reviewing, auditing or polishing an interface that already exists",
        body: r##"# Reviewing and polishing an existing interface

## Reviewing
1. Run the `design_check` tool and keep its results.
2. Look at the real screens, at phone and desktop width, if you can take screenshots; otherwise read the markup and styles of the main screens.
3. Score each of these from 0 (broken) to 3 (good), with one sentence of evidence each:
   hierarchy · layout and spacing · type · colour and contrast · consistency · states and feedback · phone and desktop · access for everyone · words · character (does it look like this product, or like any product)
4. Report in this order:
   - **The three things that hurt most**, each with where (file and line, or the part of the screen), why it hurts the person using it, and the exact fix with values.
   - **Quick wins**: small fixes, one line each.
   - **What is good and should stay.**
5. Change nothing unless asked. If asked to fix, fix at the source, in the tokens or the shared component, not one screen at a time.

## Polishing, in this order
Each pass makes the next one easier.
1. **Alignment and spacing**: every edge on a shared line, every gap from the scale, more space between groups than inside them.
2. **Type**: fewer sizes, a clearer step between levels, line length and line height.
3. **Colour**: fewer colours, contrast fixed, the accent used only where it matters.
4. **States**: hover, focus, pressed, disabled, loading, empty, error.
5. **Movement**: short, purposeful, and off for people who asked.
6. **Words**: specific, and consistent in what things are called.

## What is usually wrong
- The main action does not stand out. Make it larger and make the things around it quieter; do not add another colour.
- Padding differs from box to box. Put it on the scale.
- Too many font sizes one or two pixels apart. Collapse to the scale.
- Pale grey text. Darken it to 4.5 to 1.
- Corners of several sizes. Reduce to the family in use.
- Icons not centred on their text. Centre with flex and size the icon to the line height.
- Double borders where boxes meet. Remove one.
- Buttons and fields of different heights in one row. Give them one height.
- Reading text with no maximum width. Add one.
- A heading that leaves one word alone on its last line. Use `text-wrap: balance`.
- Hover styles with no focus style. Add focus-visible to match.
- The same thing called by two names. Choose one.
"##,
    },
];

/// The core with the list of parts added at the end, as the skill tool returns it.
pub fn core() -> String {
    let mut s = CORE.trim_end().to_string();
    s.push('\n');
    for p in PARTS {
        s.push_str(&format!("- `frontend-design/{}`: {}\n", p.name, p.when));
    }
    s
}
