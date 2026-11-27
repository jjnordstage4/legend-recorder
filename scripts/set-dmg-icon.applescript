use framework "AppKit"
use scripting additions

on run argv
    set imagePath to item 1 of argv
    set targetPath to item 2 of argv
    set image to current application's NSImage's alloc()'s initWithContentsOfFile:imagePath
    if image is missing value then error "Could not load icon image: " & imagePath
    current application's NSWorkspace's sharedWorkspace()'s setIcon:image forFile:targetPath options:0
end run