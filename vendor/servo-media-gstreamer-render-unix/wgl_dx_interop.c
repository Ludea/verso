#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <unknwn.h>
#include <GL/gl.h>
#include <stdint.h>
#ifndef GL_CLAMP_TO_EDGE
#define GL_CLAMP_TO_EDGE 0x812F
#endif

typedef HANDLE (WINAPI *PFNWGLDXREGISTEROBJECTNV)(
    HANDLE, void *, GLuint, GLenum, GLenum);
typedef BOOL (WINAPI *PFNWGLDXUNREGISTEROBJECTNV)(HANDLE);
typedef BOOL (WINAPI *PFNWGLDXLOCKOBJECTSNV)(HANDLE, GLint, HANDLE *);
typedef BOOL (WINAPI *PFNWGLDXUNLOCKOBJECTSNV)(HANDLE, GLint, HANDLE *);

static int load_interop_functions(
    PFNWGLDXREGISTEROBJECTNV *register_object,
    PFNWGLDXUNREGISTEROBJECTNV *unregister_object,
    PFNWGLDXLOCKOBJECTSNV *lock_objects,
    PFNWGLDXUNLOCKOBJECTSNV *unlock_objects)
{
    PROC proc;

    if (!wglGetCurrentContext())
        return 0;

    if (register_object) {
        proc = wglGetProcAddress("wglDXRegisterObjectNV");
        if (!proc || proc == (PROC)1 || proc == (PROC)2 ||
            proc == (PROC)3 || proc == (PROC)-1)
            return 0;
        *register_object = (PFNWGLDXREGISTEROBJECTNV)proc;
    }

    if (unregister_object) {
        proc = wglGetProcAddress("wglDXUnregisterObjectNV");
        if (!proc || proc == (PROC)1 || proc == (PROC)2 ||
            proc == (PROC)3 || proc == (PROC)-1)
            return 0;
        *unregister_object = (PFNWGLDXUNREGISTEROBJECTNV)proc;
    }

    if (lock_objects) {
        proc = wglGetProcAddress("wglDXLockObjectsNV");
        if (!proc || proc == (PROC)1 || proc == (PROC)2 ||
            proc == (PROC)3 || proc == (PROC)-1)
            return 0;
        *lock_objects = (PFNWGLDXLOCKOBJECTSNV)proc;
    }

    if (unlock_objects) {
        proc = wglGetProcAddress("wglDXUnlockObjectsNV");
        if (!proc || proc == (PROC)1 || proc == (PROC)2 ||
            proc == (PROC)3 || proc == (PROC)-1)
            return 0;
        *unlock_objects = (PFNWGLDXUNLOCKOBJECTSNV)proc;
    }

    return 1;
}

int32_t servo_media_wgl_dx_interop_supported(void)
{
    PFNWGLDXREGISTEROBJECTNV register_object = NULL;
    PFNWGLDXUNREGISTEROBJECTNV unregister_object = NULL;
    PFNWGLDXLOCKOBJECTSNV lock_objects = NULL;
    PFNWGLDXUNLOCKOBJECTSNV unlock_objects = NULL;

    return load_interop_functions(
        &register_object, &unregister_object, &lock_objects, &unlock_objects);
}

int32_t servo_media_wgl_dx_import_texture(
    void *interop_device,
    void *d3d11_resource,
    uint32_t *texture_id,
    void **interop_object)
{
    PFNWGLDXREGISTEROBJECTNV register_object = NULL;
    PFNWGLDXUNREGISTEROBJECTNV unregister_object = NULL;
    PFNWGLDXLOCKOBJECTSNV lock_objects = NULL;
    PFNWGLDXUNLOCKOBJECTSNV unlock_objects = NULL;
    HANDLE object;
    GLuint texture = 0;
    GLint previous_texture = 0;

    if (!interop_device || !d3d11_resource || !texture_id || !interop_object)
        return 0;
    *texture_id = 0;
    *interop_object = NULL;

    if (!load_interop_functions(
            &register_object, &unregister_object, &lock_objects, &unlock_objects))
        return 0;

    glGetIntegerv(GL_TEXTURE_BINDING_2D, &previous_texture);
    glGenTextures(1, &texture);
    if (!texture)
        return 0;

    glBindTexture(GL_TEXTURE_2D, texture);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);

    object = register_object(
        (HANDLE)interop_device,
        d3d11_resource,
        texture,
        GL_TEXTURE_2D,
        0 /* WGL_ACCESS_READ_ONLY_NV */);
    if (!object) {
        glBindTexture(GL_TEXTURE_2D, (GLuint)previous_texture);
        glDeleteTextures(1, &texture);
        return 0;
    }

    if (!lock_objects((HANDLE)interop_device, 1, &object)) {
        // Do not delete a GL texture while WGL still has it registered.
        if (unregister_object(object))
            glDeleteTextures(1, &texture);
        glBindTexture(GL_TEXTURE_2D, (GLuint)previous_texture);
        return 0;
    }

    glFlush();
    glBindTexture(GL_TEXTURE_2D, (GLuint)previous_texture);
    *texture_id = texture;
    *interop_object = object;
    return 1;
}

int32_t servo_media_wgl_dx_lock_texture(
    void *interop_device,
    void *interop_object)
{
    PFNWGLDXLOCKOBJECTSNV lock_objects = NULL;
    HANDLE object = (HANDLE)interop_object;

    if (!interop_device || !interop_object)
        return 0;
    if (!load_interop_functions(NULL, NULL, &lock_objects, NULL))
        return 0;

    if (!lock_objects((HANDLE)interop_device, 1, &object))
        return 0;
    glFlush();
    return 1;
}

int32_t servo_media_wgl_dx_unlock_texture(
    void *interop_device,
    void *interop_object)
{
    PFNWGLDXUNLOCKOBJECTSNV unlock_objects = NULL;
    HANDLE object = (HANDLE)interop_object;

    if (!interop_device || !interop_object)
        return 0;
    if (!load_interop_functions(NULL, NULL, NULL, &unlock_objects))
        return 0;

    return unlock_objects((HANDLE)interop_device, 1, &object) ? 1 : 0;
}

int32_t servo_media_wgl_dx_destroy_texture(
    void *interop_object,
    uint32_t texture_id)
{
    PFNWGLDXUNREGISTEROBJECTNV unregister_object = NULL;
    HANDLE object = (HANDLE)interop_object;

    if (!interop_object || !texture_id)
        return 0;
    if (!load_interop_functions(NULL, &unregister_object, NULL, NULL))
        return 0;
    if (!unregister_object(object))
        return 0;

    glDeleteTextures(1, &texture_id);
    return 1;
}

void servo_media_wgl_dx_add_ref_resource(void *resource)
{
    if (resource)
        ((IUnknown *)resource)->lpVtbl->AddRef((IUnknown *)resource);
}

void servo_media_wgl_dx_release_resource(void *resource)
{
    if (resource)
        ((IUnknown *)resource)->lpVtbl->Release((IUnknown *)resource);
}
