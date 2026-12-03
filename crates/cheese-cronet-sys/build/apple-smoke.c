#include <stdbool.h>
#include "cronet_c.h"

int main(void) {
    Cronet_EnginePtr engine = Cronet_Engine_Create();
    Cronet_EngineParamsPtr params = Cronet_EngineParams_Create();
    Cronet_RESULT result = Cronet_Engine_StartWithParams(engine, params);
    Cronet_EngineParams_Destroy(params);
    if (result == Cronet_RESULT_SUCCESS) {
        result = Cronet_Engine_Shutdown(engine);
    }
    Cronet_Engine_Destroy(engine);
    return result != Cronet_RESULT_SUCCESS;
}
