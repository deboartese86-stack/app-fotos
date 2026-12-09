# Modelo de reconocimiento de imágenes

- `mobilenetv2-12.onnx`: MobileNetV2 del ONNX Model Zoo
  (https://github.com/onnx/models, `validated/vision/classification/mobilenet`), licencia Apache-2.0.
  SHA-256: c0c3f76d93fa3fd6580652a45618618a220fced18babf65774ed169de0432ad5
- `imagenet-synset.txt`: nombres de las 1000 clases de ImageNet (mismo repositorio).

Se usa solo dentro de la app, sin internet, para buscar fotos por lo que sale en ellas.

## Caras (OpenCV Zoo, https://github.com/opencv/opencv_zoo)

- `face_detection_yunet_2023mar.onnx`: YuNet, detector de caras. Licencia MIT.
  SHA-256: 8f2383e4dd3cfbb4553ea8718107fc0423210dc964f9f4280604804ed2552fa4
- `face_recognition_sface_2021dec.onnx`: SFace, 128 números por cara para saber si dos caras son de la misma persona. Licencia Apache-2.0.
  SHA-256: 0ba9fbfa01b5270c96627c4ef784da859931e02f04419c829e83484087c34e79

Solo se usan si el usuario activa «Personas», y todo se queda en el dispositivo.

## Gatos y perros (OpenCV Zoo)

- `object_detection_nanodet_2022nov.onnx`: NanoDet-Plus (COCO, 80 clases; se usan «gato» y «perro»). Licencia Apache-2.0.
  Original SHA-256: 4b82da9944b88577175ee23a459dce2e26e6e4be573def65b1055dc2d9720186.
  Retocado para que funcione con `tract` sin cambiar los resultados (diferencia 0 con onnxruntime):
  los pesos se quitaron de las entradas del grafo y los 4 `Resize` usan `scales` fijos (×2 / ×0,5) en lugar de `sizes`.
  SHA-256 del retocado: ea3e369c75f9ead9ae1ddacc5740b2bd43207d3dce9523bdfd036c3974cdb11e
- El parecido entre animales usa `mobilenetv2-12.onnx` (los 1280 números de la penúltima capa).

Solo se usan si el usuario activa «Personas», y todo se queda en el dispositivo.
