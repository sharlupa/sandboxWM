/* Small real X11 client for the Wayland/X11 clipboard integration test. */
#include <X11/Xlib.h>
#include <X11/Xatom.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

int main(int argc, char **argv) {
    if (argc < 3) return 2;
    alarm(12);
    Display *d = XOpenDisplay(NULL);
    if (!d) return 3;
    Window w = XCreateSimpleWindow(d, DefaultRootWindow(d), 0, 0, 300, 150, 0, 0, 0);
    XStoreName(d, w, "sandboxWM selection test");
    XSelectInput(d, w, StructureNotifyMask | PropertyChangeMask);
    XMapWindow(d, w);
    Atom selection = XInternAtom(d, argv[2], False);
    Atom utf8 = XInternAtom(d, "UTF8_STRING", False);
    Atom targets = XInternAtom(d, "TARGETS", False);
    Atom property = XInternAtom(d, "SANDBOXWM_TEST", False);
    int writing = !strcmp(argv[1], "write");
    for (;;) {
        XEvent event;
        XNextEvent(d, &event);
        if (event.type == MapNotify) {
            if (writing) { XSetSelectionOwner(d, selection, w, CurrentTime); XSync(d, False); puts("ready"); fflush(stdout); }
            else XConvertSelection(d, selection, utf8, property, w, CurrentTime);
            XFlush(d);
        } else if (event.type == SelectionNotify && !writing) {
            if (event.xselection.property == None) return 4;
            Atom actual; int format; unsigned long count, remaining; unsigned char *data = NULL;
            XGetWindowProperty(d, w, property, 0, 65536, True, AnyPropertyType, &actual, &format, &count, &remaining, &data);
            if (format != 8 || remaining) return 5;
            fwrite(data, 1, count, stdout); fflush(stdout); XFree(data); XCloseDisplay(d); return 0;
        } else if (event.type == SelectionRequest && writing) {
            XSelectionRequestEvent *request = &event.xselectionrequest;
            Atom p = request->property ? request->property : request->target;
            XEvent response = {0}; response.xselection.type = SelectionNotify;
            response.xselection.display = d; response.xselection.requestor = request->requestor;
            response.xselection.selection = request->selection; response.xselection.target = request->target;
            response.xselection.time = request->time; response.xselection.property = p;
            if (request->target == targets) {
                Atom supported[] = {targets, utf8, XA_STRING};
                XChangeProperty(d, request->requestor, p, XA_ATOM, 32, PropModeReplace, (unsigned char *)supported, 3);
            } else if (request->target == utf8 || request->target == XA_STRING) {
                const char *text = argc > 3 ? argv[3] : "";
                XChangeProperty(d, request->requestor, p, request->target, 8, PropModeReplace, (unsigned char *)text, strlen(text));
            } else response.xselection.property = None;
            XSendEvent(d, request->requestor, False, 0, &response); XFlush(d);
        }
    }
}
